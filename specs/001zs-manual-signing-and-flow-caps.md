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
   asked, the adapter decodes the unsigned transaction itself (rust-bitcoin; for Ethereum the
   adapter's own EIP-1559 codec, fbx-custody spec 6 decision 4) and refuses it unless it matches
   its attempt kind and rail. Every kind: the inputs are exactly the authorized outpoints
   (Bitcoin) or the sender and nonce are the authorized ones (Ethereum), and the fee, from input
   values read on our own node or the fee bound, is at most the cap. The chain id and token are
   the rail's, per plan 1zr section 3: chain id 1 and Tether's pinned contract on a mainnet
   journal, the network's chain id (11,155,111 Sepolia, 31,337 anvil) and the rail's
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

### 2.5 The signed shape of a Bitcoin preparation (issue #503, plan, class A)

**The gap.** On a pilot-rules journal the writer checks a Bitcoin preparation's signed bytes in
`bitcoin_terms` (`crates/fbx-server/src/ledgers.rs:4502-4557` on main): the authorized outpoints, one
output paying the destination the amount, change only to a house address, and the txid. Its parser
(`crates/fbx-journal/src/transaction.rs:102-178`) skips the witnesses and takes legacy bytes.
Nothing reads the witness or the sighash byte. A signature whose hash type is not `ALL` does not
commit to the outputs, so whoever holds the signed transaction can change them. Custody's adapter
checks this before a preparation is posted (fbx-custody spec 005, items 3 and 4); the exchange is
the independent second check, and today it has none.

**One path for the writer and replay.** The writer reaches `bitcoin_terms` through `Book::prepare`
(`book.rs:1577`, `prepare_event_check`), and replay calls the same `Book::prepare`
(`replay.rs:797`). The new check goes inside `bitcoin_terms`, after today's parse succeeds and
before the terms are compared, so both refuse the same bytes with the same text. Today's refusal
of bytes that are not one whole transaction ("invalid Bitcoin transaction", a trailing byte
included: `transaction.rs:164-167`, pinned by `transaction_parsers.rs:86`) stays as it is, so the
writer and replay never reach B0 below; B0 makes the shape check itself read nothing else.

**The rules.** Every Bitcoin preparation of a pilot-rules journal must meet all eleven. The check
reports the first rule broken, in the order B0, B1, B3, then input by input B2, B4, B6, B7, B9, B8,
B10, then B5. The refusal's text is the rule's text below, from a typed rule (`fbx_journal::BitcoinShape`)
that the writer and the line checker word alike.

| Rule | The bytes must | Where the rule comes from |
| --- | --- | --- |
| B0 | be one whole consensus-encoded transaction, no byte left over | Consensus encoding; already true of every preparation the writer takes (`transaction.rs:164-167`) |
| B1 | be in segwit serialization: marker `00`, flag `01` | BIP 144. The house wallet spends only P2WPKH coins (fbx-custody `planned.rs:199-205`, spec 005 item 3), which need a witness |
| B2 | give every input an empty scriptSig | BIP 141: a native P2WPKH spend has none; a nested one (P2SH) would carry a push. Custody refuses any other (`planned.rs:206`) |
| B3 | be version 2 | What Bitcoin Core's wallet writes; custody's answer must have the planned txid, which covers the version (spec 005 item 1) |
| B4 | give every input sequence `0xfffffffd` | Custody funds with `"replaceable": true` (`planned.rs:89`), which Bitcoin Core turns into BIP 125's `0xfffffffd` |
| B5 | have a lock time below 500,000,000 (a block height, or 0) | Custody passes lock time 0 (`planned.rs:94-105`, the `0` at line 100); Core's own wallet writes the tip height. 500,000,000 is the consensus split between heights and times (`bitcoin::absolute::LOCK_TIME_THRESHOLD`) |
| B6 | give every input a witness of exactly two items, a signature and a public key | BIP 141's P2WPKH witness; custody refuses any other count (`planned.rs:206`) |
| B7 | have every signature in strict DER, its hash type byte last | BIP 66 (`IsValidSignatureEncoding`, consensus since 2015) |
| B8 | have every signature's `r` in 1 to n-1 and `s` in 1 to n/2 (low S) | BIP 146's `LOW_S` rule, a Core standardness rule (not consensus); custody refuses high S (`planned.rs:228-232`). Any signature that can verify has `r` and `s` in 1 to n-1 (SEC 1, 4.1.4) |
| B9 | have every signature end in `01`, `SIGHASH_ALL` | Issue #503; custody refuses `NONE`, `SINGLE` and any `ANYONECANPAY` (`planned.rs:214-220`, spec 005 item 3) |
| B10 | have every public key 33 bytes, a compressed point on secp256k1 | BIP 143 (only compressed keys in P2WPKH, Core's `WITNESS_PUBKEYTYPE` policy); custody decodes it as a `CompressedPublicKey` (`planned.rs:221`) |

The rule texts, as the refusal and the checker name them:
B0 "a Bitcoin preparation is one whole consensus-encoded transaction";
B1 "a Bitcoin preparation is in segwit serialization";
B2 "every input of a Bitcoin preparation has an empty scriptSig";
B3 "a Bitcoin preparation is version 2";
B4 "every input of a Bitcoin preparation has sequence 0xfffffffd";
B5 "a Bitcoin preparation's lock time is below 500,000,000";
B6 "every input's witness is exactly a signature and a public key";
B7 "every input's signature is strict DER (BIP 66)";
B8 "every input's signature has r below the curve order and a low s, neither zero";
B9 "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)";
B10 "every input's public key is a 33-byte compressed point".

**The house wallet's real shape matches every rule.** Two transactions signed by a Bitcoin Core
30.2 regtest wallet are kept in `check/fixtures/pilot_custody_smoke_answers.json` (spike 16). Both
are version 2, segwit, one input with an empty scriptSig and sequence `0xfffffffd`, lock times 101
and 107 (heights), and a witness of a 71-byte strict-DER low-S signature ending `01` and a 33-byte
key starting `03`. Command: a script that splits each hex transaction there into its fields and
runs BIP 66's reference check (kept with the PR's evidence). Custody's planned send
(`walletcreatefundedpsbt` with lock time 0 and `replaceable`, `planned.rs:87-105`) gives the same
shape. Custody plans only sends for a device today (`planned.rs:74-76`); its Bitcoin bumps and
cancels must keep this shape too (open item 1).

**(a) The key is not matched to the coin's script here.** An authorization carries only outpoints
(txid and output index, `InputsOrNonce::Outpoints`), not the scripts they pay. The journal knows
the script of some coins (a deposit's identity, a journaled preparation's own change) but not of
every coin an authorization may name, and requiring that would be a new cross-record rule. So the
exchange does not check that each key is the one its coin pays. Custody does
(`planned.rs:223-227`).

**(b) Signatures are not verified here: this check is shape and flag only.** BIP 143's digest
needs each spent coin's value, which the journal does not carry for every input. Custody's adapter
is the one that verifies each signature against the planned transaction and its coins' values
(`planned.rs:233-247`, spec 005 item 4). The flag alone still closes the swap: a signature's last
byte is the hash type its own verification uses. With `01` on every input, any journaled
transaction that can be mined commits to every input and output, as long as every coin it spends
is P2WPKH. The exchange does not check spent script types: a crafted P2WSH coin, or a P2TR coin of
an unknown leaf version, could take a two-item witness with no signature check. That needs the
exchange to authorize such a coin, which custody never asks for (it spends only P2WPKH house
coins, `planned.rs:199-205`). A signature made under `NONE` but
ending `01` does not verify, so that transaction cannot be mined and moves no money; the node
refuses its broadcast, the journal records the refusal, and a cancel ends the withdrawal as today.

**(c) Compatibility.** `prepare_event_check` returns at once unless the journal is pilot-rules
(`ledgers.rs:4269-4271`), and the line checker runs its terms only in a mainnet or rehearsal
journal (`journal_lines.py:1603`). So a test-rules journal, the live pilot's included, keeps today's
acceptance exactly. The code shows it, and these existing tests show it unchanged: the format-2
vector's four Bitcoin preparations on a test journal are 64 bytes that are no transaction at all
(`02000000` then `11…`, `22…`, `33…`, `44…`) and still pass `check/journal_lines.py`; the writer's
`an_attempt_is_prepared_broadcast_and_sent_and_a_restart_shows_it_in_watch` (`writer.rs:7269`)
prepares 40 bytes of one repeated byte on a test journal and replays them. No test-rules vector or
fixture changes. On a pilot-rules journal this is a new replay check, so a format change under
001a section 2. It is made in place under 001zzc section 8's condition: no pilot-rules journal is
retained anywhere (the rollout's `journal_rules` fact refuses a pilot-rules host), and gate G5 is
closed. An older release accepts everything this release writes, so a rollback can always replay
the journal; the full replay of 001zzc section 8 condition 2 refuses a release that could not.
After G5 lifts, a change like this needs a new journal and key ceremony.

**(d) Every kind of Bitcoin preparation.** `bitcoin_terms` runs for every Bitcoin preparation that
reaches the terms: send, bump, cancel, and both kinds of recovery preparation (an expired attempt
under R1x, and a live attempt from `ambiguous`, plan 1zzc), so all meet the same rules. A repeat of a
journaled preparation must equal the first byte for byte (`prepare_repeat_check`), so it meets them
too. No kind needs an exception. One case for custody: low S is policy, not consensus, so a miner
could mine our transaction with `s` flipped to `n - s` (the same txid). If R1x then reads those
bytes back from the node, B8 refuses them; the adapter posts the low-S form, which is the same
transaction and txid (open item 2). Completions match a preparation by txid, not by bytes.

**An already-mined transaction with a fault outside its witness.** A fault in the version, a
sequence, the lock time or a scriptSig changes the txid, so no fixed form of the bytes can be
journaled. The coin then looks spent by a stranger. The operator keeps the rail paused and does
**not** post the withdrawal's failure: that would return the hold to a user who was already paid.
The only fix is a release, which after G5 means a new journal. No transaction custody builds today
can reach this case (custody's answer must have the planned txid). A witness-only fault (high S,
a flag other than `01`, the key's or the signature's encoding) keeps the txid: normalize `s`, or
sign the same plan again with `SIGHASH_ALL`, and post that.

**The checker's historical stages.** `check/journal_lines.py` also has stages `S1` and `S2`. They
are plan 1zr's staged record forms (which fields `deposit_address`, `house_address` and the gas
fields carry), built only by the selftest's `stage_problems` from the same generator; the command
line always runs `final`, and no staged journal is retained. The shape check is not one of plan
1zr's staged forms, so it applies at every stage, as the writer applies it to every pilot-rules
journal.

**Build or buy.** rust-bitcoin 0.32 is already a dependency of `fbx-journal`
(`crates/fbx-journal/Cargo.toml`, `bitcoin = "0.32"`, 0.32.102 in `Cargo.lock`) and already used in
`transaction.rs`. It decodes the transaction (version, scriptSigs, sequences, witness items, lock
time: `bitcoin::consensus::deserialize::<Transaction>`), splits heights from times
(`LockTime::is_block_height`), and checks the key is a point (`secp256k1::PublicKey::from_slice`,
after a length check, because it also takes 65-byte keys). BIP 66's check is transcribed from
BIP 66's reference code (about 20 lines). Neither rust-bitcoin nor secp256k1 exposes it:
`ecdsa::Signature::from_slice` uses libsecp256k1's DER parser, which takes negative and over-long
integers that BIP 66 refuses. A web search (2026-12-24, "rust crate BIP66 strict DER") found no
crate with BIP 66's exact check; `bitcoin-rs-consensus` wraps that same rust-bitcoin parser. The `r`
and `s` bounds use `num-bigint`, as the Ethereum parser in the same file does. No new dependency;
`deny.toml` is unchanged. The line checker stays standard-library Python, like its own
`bitcoin_tx`, and uses `check/secp256k1_sec1.py`'s `lift_x` for B10.

**Fixtures the rules reach.** Two pilot-rules vector lines carry a Bitcoin preparation, and both
have a made-up witness: 71 bytes starting `30` but not DER and not ending `01`
(`record_lines_mainnet.json` line 30, `record_lines_pilot_eth.json` `rehearsal_deposit_day` line
38). They come from the generator's `bitcoin_tx` (`check/journal_lines_selftest.py:846-860`). The
process is fixed, not the output: `bitcoin_tx` writes a 71-byte strict-DER signature with `r` and
`s` below n/2 and `01` last, and a 33-byte key on the curve, both drawn from the same labels, the
same lengths as before. Then `--write-mainnet`, `--write-pilot-eth` and `--write-snapshots`
regenerate the two vector files and the `mainnet` and `rehearsal` snapshot states and their `.hex`.
These signatures do not verify: nothing in the exchange can verify them (b). Only witness bytes
change, so every txid stays; the record hashes from those lines on change. The same made-up witness
is written by hand in `writer.rs` (`W27_CANCEL_TX`, `btc_tx`), `sweeps.rs` (`bitcoin_bump`),
`http.rs` (`W27_CANCEL_TX`) and the golden watch answer
`crates/fbx-api/tests/fixtures/watch_without_resolutions_btc.json`; each takes the generator's
witness. The `mainnet_edge` and `pilot_eth` snapshot fixtures keep theirs: a snapshot restore never
parses Bitcoin bytes. No line is appended to a vector file, so the plan 1zt slice 0 lines still
append after a mechanical regeneration. `APPEND_FUZZ_V21_ACCEPTS` (6,169) and
`APPEND_FUZZ_V21_MULTI_LINE_ACCEPTS` (4,261) draw on every vector line; same-length lines should not
move them, but that is measured on the build server, and if they move both are updated in the
tests commit with the fbx-io suite run whole.

**Tests by outcome (all fail before the code).**
- `crates/fbx-server/src/ledgers/tests/bitcoin_shape.rs`, one test per rule. Each takes the
  mainnet vector's preparation as the control (taken by `prepare_event_check` and by replay), then
  its plants, each refused by `prepare_event_check` and by replay of the vector with the plant in
  its place, both naming the rule: B1 legacy serialization; B2 a nested-segwit scriptSig; B3
  version 1; B4 sequence `0xffffffff`; B5 lock time 500,000,000 (and 499,999,999 taken); B6 a
  witness of one item and of three; B7 a signature with excess zero padding; B8 a high-S signature
  and a zero `r`; B9 `NONE`, `SINGLE` and `ALL|ANYONECANPAY`; B10 a 65-byte key and a 33-byte key
  off the curve. A plant changes only its rule's field and re-derives the txid, so with its rule
  removed it would pass every other check.
- `crates/fbx-journal/tests/transaction_parsers.rs`,
  `the_house_wallet_shape_check_reads_only_one_whole_transaction`: B0. The vector's preparation is
  taken; a trailing byte and a missing byte are refused by B0. Through the writer the same bytes
  are refused earlier by today's parse, so no writer test is added for them: it would pass without
  this change.
- `crates/fbx-server/tests/writer.rs`,
  `a_bitcoin_preparation_off_the_house_wallet_shape_is_refused_live_and_on_replay`: on
  the mainnet journal, withdrawal 27's cancel, the live writer refuses every plant above naming its
  rule and writes nothing, then takes the control, and a replay from the launch reads alike; a
  journal with the `NONE` plant appended past the writer is refused by replay, naming B9.
- `check/journal_lines_selftest.py`: the same plants in `mainnet_plants`, each refused by exactly
  the check "a pilot-rules Bitcoin withdrawal_prepared has the house wallet's signed shape (plan
  1zs section 2.5)" naming its rule.

**Planned wrong-build table.** Each build removes one rule alone; the named test goes red on its
own assertion (the plant is taken, or refused by a later rule's text).

| Build | Red |
| --- | --- |
| B0 removed (a partial decode) | the fbx-journal B0 test: the trailing byte is taken |
| B1 removed | B1's test: the legacy plant is refused by B6's text, not B1's |
| B2 removed | B2's test: the scriptSig plant is taken |
| B3 removed | B3's test: version 1 is taken |
| B4 removed | B4's test: `0xffffffff` is taken |
| B5 removed | B5's test: 500,000,000 is taken |
| B6 removed | B6's test: three items are taken; one item is refused by B10's text |
| B7 removed | B7's test: the padded signature is taken |
| B8 removed | B8's test: high S and zero `r` are taken |
| B9 removed | B9's test and the writer test: `NONE` is taken |
| B10 removed | B10's test: both keys are taken |
| the checker's rule removed (each) | its selftest plant: refused by no check |

**Measured, the line checker (2026-12-24, on the code commit, gurjar).** For each rule, a copy of
`check/` with only that rule's `return` in `bitcoin_shape_problem` replaced by `pass`, then the 15
plants run through the selftest's own `refused_mainnet`. With no rule removed all 15 are refused by
exactly their own rule. Each build turns exactly its own plants red and no other plant:

| Checker build | Red, and how |
| --- | --- |
| B1 removed | legacy: refused by B6's text, not B1's |
| B2 removed | nested-segwit scriptSig: taken |
| B3 removed | version 1: taken |
| B4 removed | sequence `0xffffffff`: taken |
| B5 removed | lock time 500,000,000: taken |
| B6 removed | three items: taken; one item: refused by B10's text, not B6's |
| B7 removed | padded `r`: taken |
| B8 removed | high S, zero `r`: taken |
| B9 removed | `NONE`, `SINGLE`, `ALL\|ANYONECANPAY`: taken |
| B10 removed | 65-byte key, key on no point: taken |

**Measured, Rust (2026-12-24, build server 2).** On the code commit with no rule removed, the B0
test, the ten `ledgers::tests::bitcoin_shape` tests and the writer test pass. On the tests commit
(no code) the B0 test does not compile (no `bitcoin_shape`), all ten `bitcoin_shape` tests fail
("the writer's check takes …") and the writer test fails (the legacy plant is journaled). Each
build below deletes one rule's `if` block in `bitcoin_shape` (B0: a partial decode instead):

| Rust build | Red, and how |
| --- | --- |
| B0 removed | the B0 test: the trailing byte is taken (`Ok(())`) |
| B1 removed | B1's test and the writer test: legacy refused by B6's text, not B1's; 9 of 10 pass |
| B2 removed | B2's test and the writer test: the nested scriptSig is taken; 9 of 10 pass |
| B3 removed | B3's test and the writer test: version 1 is taken; 9 of 10 pass |
| B4 removed | B4's test and the writer test: `0xffffffff` is taken; 9 of 10 pass |
| B5 removed | B5's test and the writer test: 500,000,000 is taken; 9 of 10 pass |
| B6 removed | B6's test and the writer test: one item refused by B10's text, not B6's; 9 of 10 pass |
| B7 removed | B7's test and the writer test: the padded `r` is taken; 9 of 10 pass |
| B8 removed | B8's test and the writer test: high S is taken; 9 of 10 pass |
| B9 removed | B9's test and the writer test: `SIGHASH_NONE` is taken; 9 of 10 pass |
| B10 removed | B10's test and the writer test: the 65-byte key is taken; 9 of 10 pass |

**Measured, the fixture change.** The code commit with the six old fixture files (the two vector
files and the `mainnet` and `rehearsal` snapshot states and `.hex`): `fbx-server --lib` fails 80
of 293 tests (exit 101), among them the vector-driven book, `encoding4`, `deposit_day` and
`expiry` tests. So the regenerated fixtures are needed by the code, not only by the new tests.
The append-fuzz counts did not move: the whole fbx-io suite passed with
`APPEND_FUZZ_V21_ACCEPTS` 6,169 and `APPEND_FUZZ_V21_MULTI_LINE_ACCEPTS` 4,261 unchanged.

**A fixture-migration exception to "every touched test fails without the code".** These touched
tests pass without the code, because they only carry the house wallet's witness in place of the
made-up one: `W27_CANCEL_TX` in `writer.rs` and `http.rs`, `btc_tx` in `writer.rs`, `bitcoin_bump`
in `sweeps.rs`, the golden watch answer `watch_without_resolutions_btc.json`, the two vector files
and the `mainnet` and `rehearsal` snapshot states. The counter-case is measured above: with the
old fixtures the code fails 80 of 293 `fbx-server --lib` tests.

**Commands.** Locally: `python3 -I check/journal_lines.py`, `python3 -I
check/journal_lines_selftest.py`, `python3 check/snapshot_encoding_4_selftest.py`,
`check/timing_literals.py`. On the build server: fmt, clippy, the fbx-journal, fbx-server, fbx-io
and fbx-api suites, and the wrong builds above.

**Open items.** 1. Custody's Bitcoin bump and cancel, when built, must sign version 2,
`0xfffffffd`, a height lock time and `SIGHASH_ALL`; else the exchange refuses them. 2. Custody's
R1x path should post the low-S form of a mined transaction (d). 3. Custody's plan pins
`replaceable` and the lock time but not the version (`planned.rs:87-101`). If a later Bitcoin Core
made version 3 its wallet default, every plan would break B3; custody must pin version 2, or have
`planned()` refuse an unsigned transaction off this shape. 4. These rules write single-key P2WPKH
custody into the pilot-rules record format. Moving the house to P2WSH multisig or to taproot after
G5 needs a new journal and key ceremony.

**Review round 1 (2026-12-24: Opus REWORK, two P2s; Codex REWORK, two P3s; both found the code
correct).** Rework, tests first:

| Finding | Ruling |
| --- | --- |
| Opus P2-1: "every input" is never tested; a build checking only input 0 passes every test | Fixed: two plants on withdrawal 27's two-input bump in `writer.rs`, and the same two in `mainnet_plants`: input 1 alone signed `0x02` (B9), input 1 alone with sequence `0xfffffffe` (B4); a two-input control is taken. Wrong build: the loop checks the first input only |
| Opus P2-2, Codex P3: one DER test, no accept-side test | Fixed: one table test of `bitcoin_shape` in `transaction_parsers.rs`, and the same rows against `bitcoin_shape_problem` in the selftest. Taken: a 72-byte signature (`r` at least 2^255 with its `00` pad), `s` = n/2, the 9-byte `r` = 1, `s` = 1. Refused by B7: negative `r`, negative `s`, a zero-length integer, a length mismatch, `s` padding, a byte inside the sequence after `s`, no flag byte. Refused by B8: `s` = n/2 + 1, `r` = 0, `s` = 0. Wrong build: drop the high-bit condition for `r` (`|| (b(5) & 0x80) != 0`, and `or sig[5] & 0x80` in the checker): the 72-byte row goes red |
| Opus P3-1: `bitcoin_shape` takes a segwit-flagged string with no inputs; Python names B0 | Fixed: the function refuses no inputs under B0, with a row in the table. The writer's earlier parse already refused it, so no journal changes |
| Codex P3: the check runs at the checker's stages `S1` and `S2` | Kept, with the reason under "The checker's historical stages" |
| Opus P3-2: touched fixture tests pass without the code | Named as a fixture-migration exception, with the measured 80 of 293 |
| Opus P3-3: "commits to every input and output" holds only for P2WPKH coins | Corrected in (b) |
| Opus P3-4: version 3, sequence `0xfffffffe`, `s` = n/2 against n/2 + 1, `r` = n unpinned | `0xfffffffe`, n/2 and n/2 + 1 are now pinned (above); version 3 and `r` = n stay covered by the same comparisons as version 1 and `r` = 0 |
| Opus P3-5: no off-shape preparation through `prepare_recovery*` | Kept: every recovery route goes through the same `prepare_inner` and `prepare_event_check` (`book.rs:1513`, `1577`) |
| Opus P3-6: custody pins `replaceable` and lock time, not the version | Open item 3 |
| Opus P3-7: single-key P2WPKH is written into the record format | Open item 4 |
| Opus P3-8: stale line references | Corrected |
| Opus P3-9: B8 cited the withdrawn BIP 62 | Now BIP 146's `LOW_S` and Core standardness |
| Opus P3-10: the checker's `strict_der` returns a truthy int | Kept: used only as `not strict_der(...)` |
| Opus P3-11: a witness over 4 MB is B0 in Rust and B6 or B10 in the checker | Kept: both refuse; only the text differs |
| Opus P3-12: `mainnet_edge` and `pilot_eth` snapshot fixtures keep the made-up witness | Kept: encoding-only fixtures, never compared with replay |
| Opus operator note: an already-mined transaction with a fault outside its witness | Added after (d) |

**Measured, round 1 (2026-12-24).** Build server 2: fmt and clippy pass; the fbx-journal suite
passes 154 and the fbx-server suite 592, none failing. On the round-1 tests commit alone the table
test fails on its no-input row (`Ok(())`, not B0). Each Rust wrong build turns its own test red:
the loop on the first input only (`tx.input.iter().take(1)`): the two-input writer test journals
input 1 signed `SIGHASH_NONE`; `r`'s high-bit condition dropped: the table test refuses the 72-byte
row by B7; the no-input refusal removed: the table test's no-input row is `Ok(())`. The checker,
on gurjar: the loop on the first input only turns both two-input plants red ("taken"); `r`'s
high-bit condition dropped turns the 72-byte row red. `journal_lines.py` exits 0; the selftest
exits 0, refusing 400 mainnet plants and taking 38.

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
`funding_stop` (spec 1m section 3), as the custody service would. The monitor and the device
sessions are one long-running adapter process, the one lease holder; a device session is a
sub-task of it, and a lost lease ends both (fbx-custody spec 6, decision 7). Its threshold is a
constant with two allowed values, US$100 and US$500 (resume under US$90 and US$450). It starts at US$100.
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

### Slice 15, part 2b: rehearsal rails (plan, 2026-12-19)

Class A (money, the journal, custody addresses). A rehearsal journal is refused at replay and at
snapshot (`REHEARSAL_LATER`, `crates/fbx-server/src/ledgers.rs:1551` in `check_pilot_launch` and
`crates/fbx-server/src/ledgers/state4.rs:379` in `encoding_4`). Lifting the refusal alone would
only move it: the writer cannot read a `tb` or `bcrt` address. So part 2b first builds those
forms (plan 1zr section 3: "a canonical Bitcoin address has the human-readable part `tb` on
testnet4 and `bcrt` on regtest"), then lifts the refusal at replay and at snapshot. The staging
rehearsal before real money needs exactly this: the writer must replay a pilot-rules journal on
Bitcoin testnet4, and CI must replay one on regtest. The launch refusal (`pilot_launch_refusal`,
`PILOT_LAUNCH_LATER`) is not part 2b's; it stays until plan 1zr's S6 (part 3 and after), and
`the_writer_launches_no_pilot_rules_journal` and
`a_pilot_rules_launch_waits_for_slice_15s_authorization_times` keep passing unchanged. So the
staging proof (the staging stack launches and replays a rehearsal journal on testnet4) waits for
the slice that lifts the launch refusal, plan 1zr's S6 (overseer, 2026-12-19). Part 2b proves
replay and snapshot in CI only, on the vector journals.

**The rule.**

1. Six network names are pilot-capable. Three are the Bitcoin family: `bitcoin` (mainnet),
   `bitcoin-testnet4` and `bitcoin-regtest`. Three are the Ethereum family: `ethereum` (chain id
   1), `ethereum-sepolia` (11,155,111) and `ethereum-anvil` (31,337). No other name is in either
   family, so a Tron rail is in neither. Being in neither family is not a refusal by itself.
   Only a pilot-rules path refuses a rail outside both families, and no pilot-rules journal has a
   Tron rail. Test journals keep their Tron rails. The API's withdrawal route
   (`crates/fbx-api/src/http.rs:6511`, for any configured `BTC` or `USDT` rail, so `USDT/tron-nile`
   and `USDT/tron-tre` too) keeps calling `withdrawal_address`. Its Tron branch
   (`address.rs:47-53`: base58check, 21 bytes, version byte 0x41, behind `starts_with("tron")`)
   and its EIP-55 Ethereum branch (`address.rs:21-46`) stay as they are. Only its Bitcoin branch
   (`address.rs:9-19`) takes the predicate. `tron_version_and_checksum`
   (`crates/fbx-journal/tests/address.rs:80`) must keep passing, and part 2b adds
   `a_tron_test_rail_still_validates_its_withdrawal_address`, which calls the route on a
   `USDT/tron-nile` test rail.
2. A canonical Bitcoin address is a lower-case segwit address of its network: version 0 with a
   20-byte program (P2WPKH) or version 1 with a 32-byte program (P2TR), whose human-readable part
   is `bc` on `bitcoin`, `tb` on `bitcoin-testnet4` and `bcrt` on `bitcoin-regtest`. Every other
   address type (P2PKH, P2SH, P2WSH, P2A, future versions) and every upper-case or mixed-case
   form is refused, as today on mainnet.
3. A journal of one network refuses every other network's form. A mainnet journal never takes a
   `tb` or `bcrt` address. A rehearsal journal never takes a `bc` address. A testnet4 journal
   never takes `bcrt`, and a regtest journal never takes `tb`.
3a. Testnet3, testnet4 and signet all use `tb` (the `bitcoin` crate maps all three to
   `KnownHrp::Testnets`), so no rule can tell their addresses apart: an address is only a script
   with a network label, and the three label it the same. This is acceptable for two reasons.
   The journal names its network (`BTC/bitcoin-testnet4` in its `launch`), so the writer reads
   every `tb` address as a testnet4 script. And the chain that coins move on is chosen by the
   custody node, not by the address: the custody service runs `bitcoin-cli -testnet4` against a
   testnet4 node (`check/pilot_custody_smoke.py:198`), so a `tb` address minted for signet is
   paid, if at all, on testnet4, where it is the same script. No mainnet value can reach a `tb`
   address, and mainnet refuses `tb` (rule 3).
4. An output script becomes an address only under its journal's network: the same P2WPKH script
   is `bc1…` in a mainnet journal and `tb1…` in a testnet4 journal, and a preparation is
   compared with the authorized destination and the house addresses in that form.
5. A canonical Ethereum address stays 0x and 40 lower-case hex digits, other than the zero
   address and the journal's token contracts: Tether's constant and every rail's `token`. The
   writer and the Rust decoder refuse only Tether's constant today, while `check/journal_lines.py`
   refuses every rail token (`gen.tokens`, line 667). They must agree, so all of them take the
   journal's token set. On mainnet the set is Tether's constant alone, so nothing changes there.
6. Every rule that holds on a mainnet rail holds on the same family's rehearsal rail, with plan
   1zr section 3's three substitutions (chain id, token, address form). Every pilot-rules branch
   matches the Bitcoin family, the Ethereum family, or refuses. No branch is "Bitcoin mainnet,
   else Ethereum", which is how a regtest rail falls into the Ethereum branch today.

**One predicate, and why it is the `bitcoin` crate.** The workspace already depends on the Rust
`bitcoin` crate 0.32 (`Cargo.lock`: 0.32.102; `crates/fbx-journal/Cargo.toml:14`,
`crates/fbx-server/Cargo.toml:26`). `fbx_journal::withdrawal_address`
(`crates/fbx-journal/src/address.rs:9-19`) already maps the three Bitcoin names to
`bitcoin::Network::{Bitcoin, Testnet4, Regtest}` and parses with
`Address<NetworkUnchecked>::from_str` and `require_network`. That crate checks the
human-readable part through `KnownHrp` (`bc` is `Mainnet`; `tb` is `Testnets`, which covers
testnet3, testnet4 and signet; `bcrt` is `Regtest`) and builds an address from a script with
`Address::from_script(script, network)`. `canonical_address` and `bitcoin_script_address` do not
use it: they call the `bech32` crate (0.11) by hand with the fixed part `bech32::hrp::BC`. Part 2b
uses the `bitcoin` crate in both, because it is the robust existing tool, it is already in the
build, and its network check is the one rule 3 needs. It is narrowed to rule 2: after
`require_network`, `address_type()` must be `P2wpkh` or `P2tr` and `to_string()` must equal the
input (this refuses upper case, which the parser takes). A script is mapped by
`Address::from_script` and then kept only when its type is `P2wpkh` or `P2tr`, the same two
shapes `bitcoin_script_address` matches by hand today (`[0, 20, ..]` and `[0x51, 32, ..]`). The
Python checkers keep `check/bech32_bip350.py`, the BIP 350 reference code they already load: no
Python Bitcoin library is in the repo, and a reference implementation is the standard. The
predicate itself is ours, because no library knows this exchange's network names:
- Rust: `fbx_journal::network_family(network: &str) -> Option<NetworkFamily>`, next to
  `withdrawal_address` in `address.rs`, with `NetworkFamily::Bitcoin(bitcoin::Network)` and
  `NetworkFamily::Ethereum { chain_id: u64 }` for exactly rule 1's six names. It replaces the
  local map in `withdrawal_address`, `ethereum_network` and the chain-id match
  (`ledgers.rs:1125-1135`). `canonical_address(rail, address, tokens)` and
  `bitcoin_script_address(script, network)` take it.
- Python: a new `check/networks.py` with the same six names, each with its family, Bitcoin
  part or chain id. `check/journal_lines.py` and both oracles load it the way they load
  `bech32_bip350.py`. It replaces `BECH32_HRP` and `family` in the line checker.

**Mainnet compatibility, read from today's code.** The hand-rolled `canonical_address` calls
`bech32::segwit::decode` (bech32 0.11.1, `SegwitHrpstring::new`), then requires the `bc` part,
v0 with 20 bytes or v1 with 32 bytes, and a re-encoding equal to the input. For mainnet it does
the following today, and the `bitcoin` crate path must give the same answer for each:

| Input | Today | After part 2b |
| --- | --- | --- |
| lower-case P2WPKH (`bc1q…`, 20 bytes) or P2TR (`bc1p…`, 32 bytes) | taken as written | taken as written |
| legacy P2PKH (`1…`) or P2SH (`3…`) | refused: base58 has no `1` separator before valid bech32 characters, so `decode` fails | refused: `address_type()` is `P2pkh` or `P2sh` |
| all upper case (`BC1Q…`) | refused: `decode` takes it, but the lower-case re-encoding differs | refused: `to_string()` differs |
| mixed case | refused: `decode` returns `MixedCase` | refused: the parser refuses mixed case |
| P2WSH (v0, 32 bytes) | refused by the length rule | refused: type `P2wsh` |
| v1 with 2 bytes (P2A) or other lengths; v2 to v16 | refused by the version and length rule | refused: type `P2a` or none |
| v0 with a bech32m checksum, or v1 or above with a bech32 checksum | refused: `decode` checks the BIP 350 variant per version | refused: the crate parses with the same `bech32` 0.11 rule |
| `tb…` or `bcrt…` on mainnet | refused: the part is not `bc` | refused: `require_network(Bitcoin)` |

So part 2b changes no mainnet answer. The test
`every_mainnet_vector_address_passes_through_the_new_predicate_unchanged` takes every address in
`record_lines_mainnet.json` and in the three mainnet snapshot fixtures
(`snapshot_encoding_4_mainnet_state.json`, `_mainnet_early_state.json`, `_mainnet_edge_state.json`).
It requires `canonical_address` to accept each one with exactly its current text, and every
output script in the vector's prepared transactions to map to the same text as today's function.
`the_mainnet_address_rules_are_unchanged` pins every row above on mainnet, and
`each_network_takes_only_its_own_bitcoin_form` pins the same rows on testnet4 and regtest.
The mainnet vector holds four distinct P2WPKH addresses and one P2TR address
(`grep -o 'bc1[pq][a-z0-9]*' crates/fbx-journal/tests/record_lines_mainnet.json | sort -u`), so
both taken shapes are pinned by real vector text.

**The inventory (found 2026-12-19; file:line on the head of `q/15c`).** The search covered every
string literal of the six network names, every rail id, `bc`, `tb`, `bcrt` and `0x`, every
`starts_with`, `startswith`, `split('-')` and `matches!` on a network, and `hrp::` and
`Network::` in the non-test code of `crates/fbx-journal/src`, `crates/fbx-server/src`,
`crates/fbx-api/src` and the three Python checkers, with the lint's patterns below. "Changes" means the place must take rule 1's family, not the
exact name. "Stays" gives the reason it stays. "Data" is a listed table the lint allows.

| # | Place | Today | Becomes |
| --- | --- | --- | --- |
| 1 | `fbx-journal/src/custody.rs:997-1015` `canonical_address` | `bc` only, only when the network is exactly `bitcoin`; any other network takes the Ethereum form; refuses only Tether's constant | rules 2, 3 and 5 through `network_family` and the `bitcoin` crate; refuses an unknown network |
| 2 | `fbx-journal/src/transaction.rs:347-355` `bitcoin_script_address` | always writes `bc` | takes the network (rule 4) |
| 3 | `fbx-journal/src/address.rs:9-14` `withdrawal_address` | its own map, behind `starts_with("bitcoin")` | uses `network_family` |
| 4 | `fbx-server/src/ledgers.rs:318` `live_authorization` | `== "bitcoin"` | Bitcoin family |
| 5 | `ledgers.rs:335` `reserved_authorization` | `!= "bitcoin"` | Ethereum family |
| 6 | `ledgers.rs:822` `resolvable` | `== "bitcoin"` | Bitcoin family |
| 7 | `ledgers.rs:1431` `check_origin` | an Ethereum origin is one address only on exactly `ethereum` | Ethereum family |
| 8 | `ledgers.rs:1491-1506` `inventory_proof` | base64 only on exactly `bitcoin`, else 0x evidence | base64 on the Bitcoin family, 0x on the Ethereum family, else refused |
| 9 | `ledgers.rs:1550-1562` `check_pilot_launch` | `REHEARSAL_LATER`; the exact launch caps only when `is_mainnet()` | the refusal goes; caps and "no upgrade" on `is_pilot_rules()` (plan 1zr section 3: "the launch caps are the pilot's exact values") |
| 10 | `ledgers.rs:2084-2088` `add_mainnet_house_address` | one house address per network only on exactly `ethereum` | per Ethereum-family network, as the line checker already does (`journal_lines.py:1215`) |
| 11 | `ledgers.rs:2458` `authorize` | `== "bitcoin"` picks outpoints | Bitcoin family |
| 12 | `ledgers.rs:3960` `recovery_allowed` | `== "bitcoin"` | Bitcoin family |
| 13 | `ledgers.rs:4124` `prepare_event_check` | `== "bitcoin"` picks `bitcoin_terms` | Bitcoin family |
| 14 | `ledgers.rs:4316`, `4336` `bitcoin_terms` | `bitcoin_script_address(script)` | passes the rail's network |
| 15 | `ledgers.rs:5067` `live` | `!= "bitcoin"` | Ethereum family |
| 16 | `ledgers.rs:5767` `killers` | `!= "bitcoin"` | Ethereum family |
| 17 | `ledgers.rs:1929`, `1997`, `2021`, `2078`, `6251` (callers of `canonical_address`) | rail and address | also the journal's token set |
| 18 | `ledgers/state4.rs:379` `encoding_4` | `REHEARSAL_LATER` | the refusal goes |
| 19 | `state4.rs:393` (the `pilot` map) | `is_mainnet()` | `is_pilot_rules()` |
| 20 | `state4.rs:477` `restore_pilot` | `is_mainnet()` | `is_pilot_rules()` |
| 21 | `state4.rs:913` `dispositions_value` | `is_mainnet()` | `is_pilot_rules()` |
| 22 | `state4.rs:977` (withdrawals) | `is_mainnet()` | `is_pilot_rules()` |
| 23 | `state4.rs:1588-1594` (restore's terms) | `Custody::new(rails, operators)`, so `pilot_rules` is lost; `mainnet` from the rails | (i) keep the flag: a `pilot` map on a rehearsal rail set gives `with_pilot_rules()` on the rebuilt terms, and the local flag is `is_pilot_rules()`. The order against `with_limits` does not matter: `with_limits` (`custody.rs:698-701`) checks only `Limits::check` against the rails, and the launch decoder itself applies the limits first and the flag after (`record.rs:686-701`), with `check_deposit_day_form` last. The restore never calls `check_deposit_day_form` |
| 24 | `fbx-server/src/restore4.rs:184-196` `same_terms` | compares rails and operators | (ii) also compares `is_rehearsal()` with the launch record's terms, both ways |
| 25 | `fbx-server/src/encoding4.rs:2256-2261` `rails_consistent` | `pilot` present exactly when a rail is mainnet | rule S1 below |
| 26 | `encoding4.rs:2492` (house records) | the Ethereum set is exactly `ethereum` | each Ethereum-family network |
| 27 | `encoding4.rs:2686` `collect_authorizations` | `== "bitcoin"` | Bitcoin family |
| 28 | `encoding4.rs:2772` `authorization_history` | `== "bitcoin"` | Bitcoin family |
| 29 | `encoding4.rs:2830` `prepared_consistent` | `== "bitcoin"` | Bitcoin family |
| 30 | `encoding4.rs:3355` `mainnet_disposition_consistent` | `== "bitcoin"` | Bitcoin family |
| 31 | `encoding4.rs:2483`, `2509`, `2572`, `2683` (callers of `canonical_address`) | rail and address | also the snapshot's token set (Tether's constant and the `rails` tokens) |
| 32-39 | `check/snapshot_encoding_4.py:1052-1053` (presence), `748-755` `mainnet_address` (`r == "BTC/bitcoin"`, `bc` only, Tether only), `948` and `1024` (`== "ethereum"`), `983`, `1005`, `1030`, `1190` (`== "bitcoin"`) | exact names | rule S1; rules 2, 3 and 5; the families |
| 40-47 | `check/snapshot_encoding_5.py:1061-1062`, `763-770`, `957`, `1033`, `992`, `1014`, `1039`, `1199` | the same eight | the same |
| 48 | `check/journal_lines.py:341` `script_address(script, hrp="bc")` | a `bc` default | no default: the caller passes its network's part |
| 49 | `journal_lines.py:432` `BECH32_HRP.get(network_of(rail), "bc")` | falls back to `bc` | no fallback: an unknown network is refused |
| 50 | `journal_lines.py:2419` (check text) | says "bc1" and "Tether's contract" | names the three parts and the journal's tokens (rules 2 and 5); plants naming it follow the new text |
| 51 | `journal_lines.py:115`, `204-209`, `215`, `225`, `425`, `431` (`BECH32_HRP`, `family`, `family(..) == "bitcoin"`) | right by family, spelled with the name | `check/networks.py` calls, the same answers |
| 52 | `snapshot_encoding_4.py:657`, `668`; `_5.py:672`, `683` (`split("-", 1)[0] == "ethereum"`) | right by family, spelled with the name | `check/networks.py` calls, the same answers |
| 53 | `fbx-journal/src/custody_kinds/zr.rs:152` (a house operation's rail) | `network.split('-').next() != Some("ethereum")`: right by family | `network_family` is `Ethereum` |
| 54 | `ledgers.rs:1124-1128` (chain id) and `ledgers.rs:1133-1135` `ethereum_network` | the three Ethereum names and a prefix test | move into `network_family` |
| 55 | `ledgers.rs:1084-1087`, `encoding4.rs:2218-2220`, `journal_lines.py:133`, `487`, `snapshot_encoding_4.py:41`, `929`, `_5.py:41`, `938` (`fee_coin`, `FEE_COIN`) | by family via `split('-')`, with Tron | Bitcoin and Ethereum from the predicate; Tron by its prefix, as today (fee coins are not a pilot rule) |
| 56 | `journal_lines.py:114` `CHAIN_IDS` | the three chain ids | moves into `check/networks.py` |
| 57 | `fbx-api/src/internal_protocol.rs:994` (a credit's origin) | `starts_with("ethereum")`: an Ethereum origin is one address | `network_family` is `Ethereum`, the same rule as row 7 |
| 58 | `address.rs:21`, `47` (`withdrawal_address`) | `starts_with("ethereum")`, `starts_with("tron")` | Ethereum from the predicate; Tron stays as is (rule 1) |
| s5 | `fbx-api/src/http.rs:2802-2804` `finality` | already by family, for the page | stays: a display answer, not a pilot rule; the lint does not scan `http.rs` (below) |
| s6 | `custody.rs:1008`, `ledgers.rs:1501`, `4176`, `4182`, `journal_lines.py:120`, `409`, `420`, `snapshot_encoding_4.py:754`, `_5.py:769` (`"0x"`) | the Ethereum hex form | stays: the same on every Ethereum network |
| s7 | `fbx-api/src/internal_protocol.rs:74-79` `network_ok`, `custody_kinds.rs:1846-1851` `check_network`, `encoding4.rs:984-990` `is_network` | the grammar of a network name | stays: no family meaning, and no name literal |
| d1 | `custody.rs:13-45`, `encoding4.rs:60-72`, `journal_lines.py:107-113`, `snapshot_encoding_4.py:30-34`, `687`, `691`, `_5.py:30-34`, `702`, `706` | rail-id and network-name tables | data: allowed by name in the lint |
| s1 | `ledgers.rs:828`, `encoding4.rs:2997`, `snapshot_encoding_4.py:1113`, `snapshot_encoding_5.py:1122`, `journal_lines.py:2303` | spec 1m's ungassed resolution only on `USDT/ethereum` | stays: a rehearsal resolution carries gas (plan 1zr form), and a snapshot holding one is held until part 3 (`snapshot_hold`) |
| s3 | `encoding4.rs:60`, `1195`; `snapshot_encoding_4.py:513`; `_5.py` the same | mainnet and test rails are not mixed | stays |
| s4 | `custody.rs:559`, `encoding4.rs:1201`, `snapshot_encoding_4.py:515`, `_5.py:530`, `journal_lines.py:614` | `USDT/ethereum` names Tether's constant | stays: a mainnet-only pin |

Rows 4 to 16 and 26 to 47 are reached only in a pilot-rules journal (authorizations, origins and
the `pilot` map exist only there; `prepare_event_check` returns early otherwise). That is why a
test journal's replay and bytes cannot change, although the test fixture
`snapshot_encoding_4_state.json` uses the regtest rails.

**How a reviewer proves the inventory complete.** Tests alone cannot: a missed `== "bitcoin"` in
`live` or `killers` gives the same answer for a plain send and completion. A list of forbidden
comparisons cannot either: it misses `== 'bitcoin'`, `"bitcoin" == network`,
`matches!(network, "bitcoin")`, `starts_with("bitcoin")` and `split('-')` forms (Codex review,
2026-12-19). So the lint is an allowlist. Part 2b adds `check/network_literals.py`, modeled on
`check/timing_literals.py` (comments blanked, `#[cfg(test)]` modules blanked, `tests/` folders
and `tests.rs` files skipped), with `check/network_literals_selftest.sh`.
1. It scans `crates/fbx-journal/src`, `crates/fbx-server/src`, `crates/fbx-api/src`,
   `check/journal_lines.py`, `check/snapshot_encoding_4.py` and `check/snapshot_encoding_5.py`.
2. It finds every string literal, in either quote style, whose text is one of the six network
   names, a rail id (`BTC/…`, `ETH/…`, `USDT/…`, `TRX/…`), a family prefix (`bitcoin`,
   `ethereum`, `bitcoin-`, `ethereum-`, `tron`, `tron-`) or a segwit part (`bc`, `tb`, `bcrt`,
   `bc1`, `tb1`, `bcrt1`). It also finds `hrp::BC`, `hrp::TB`, `hrp::BCRT`, `Network::Bitcoin`,
   `Network::Testnet4`, `Network::Testnet`, `Network::Signet`, `Network::Regtest`, and
   `is_mainnet()`.
3. Each hit fails unless its file and line range is on the lint's allowlist. The list holds the
   predicate (`network_family` in `crates/fbx-journal/src/address.rs`, and `check/networks.py`,
   which the lint does not scan), the data tables of row d1, the rows marked "stays" (s1, s3 to
   s7), Tron's branch of `withdrawal_address`, `is_mainnet()` in `custody.rs` and its callers
   that mean mainnet (`fbx-api/src/launch_terms.rs:124`; `fbx-io` is not scanned), and
   `http.rs:2802-2804`. Each entry names its row in this table. An entry that no longer matches
   a hit also fails, so the list cannot go stale.
4. The selftest plants each form once in a scratch copy and requires a failure: `== "bitcoin"`,
   `== 'bitcoin'`, `"bitcoin" == network`, `!= "ethereum"`, `matches!(network, "bitcoin")`,
   `Some("bitcoin")` in a match, `starts_with("bitcoin-")`, `startswith("ethereum")`,
   `split('-').next() == Some("ethereum")`, `"BTC/bitcoin-regtest"` outside a table, `"bcrt"`,
   `hrp::BC` and `Network::Regtest`. It also plants a stale allowlist entry.
5. Review round 1 (Codex, PR #447, P2-2). An entry names a file, the enclosing function (or
   table), a literal and the exact number of times that literal occurs there. Any other number
   fails with the entry named, so a new branch in an allowed function (a second
   `"USDT/ethereum"` in `resolvable`) fails. A string literal is compared by its decoded value,
   not its spelling: Rust escapes (`\x63`, `\u{63}`, `\n`, `\\`, `\"`, a line continuation) are
   decoded, and Python's by the parser (`ast.literal_eval`; an f-string's literal parts by
   `unicode_escape`). So `"bit\x63oin"` is found as `bitcoin`. Decoding was chosen over refusing
   every escape because the scanned files hold escaped strings that are not network names
   (format strings with `\n`, for example). The call and path patterns allow whitespace
   (`is_mainnet ()`, `hrp :: BC`). The selftest plants each of these, and each fails with its own
   message: an extra occurrence in an allowed function, an escaped spelling in Rust and in Python,
   the spaced call and the spaced path.
CI runs both beside `timing_literals.py`, and the README gains one Verify row ("Every network
name in the journal's readers is in the predicate or a listed table").

On 2026-12-19 a search with these patterns finds 83 literal hits in non-test code, plus the
rail-id tables. Every hit is in rows 1 to 58, s1 to s7 or d1.

**What lifts `REHEARSAL_LATER`.** At replay, `check_pilot_launch` drops the refusal and holds a
rehearsal launch to the exact pilot caps, as a mainnet one (row 9). At snapshot, `encoding_4`
drops it and writes the `pilot` map for every pilot-rules journal (rows 18 to 22). `snapshot_hold`
(plan 1zr's S3 and S4 holds) still refuses a snapshot of a journal holding a house operation or
a record booked from receipt gas, until part 3. The constant `REHEARSAL_LATER` is removed.

**The refusal test that flips.**
`the_writer_refuses_plan_1zr_records_and_rehearsals_until_their_slices` (`ledgers.rs:7105`) ends
by requiring that `rehearsal_sepolia` is refused by name. That test is a hold marker: its name
says it waits for the slices, and plan 1zr section 9 ("S5 is built in parts") gives this part
the lift ("Part 2b builds the `tb` and `bcrt` address forms … then lifts the rehearsal refusal at
replay and at snapshot"). So the plan directs the flip, and the test is renamed
`the_writer_books_plan_1zr_records_in_mainnet_and_rehearsal_journals`. Its mainnet half stays as
it is. Its rehearsal half replays the whole `rehearsal_sepolia` journal (testnet4, `tb`). It
requires the ETH house balance and the bound `tb` seat address that the line checker's replay
gives, copied from its output, not reasoned. No other test asserts the rehearsal refusal
(`rtk proxy grep -rn "a rehearsal journal waits" crates` finds only this one).

**The new test `a_rehearsal_journal_enforces_deposit_day`** (in
`crates/fbx-server/src/ledgers/tests/deposit_day.rs`) replays `rehearsal_deposit_day`
(regtest and anvil, `bcrt`) through the writer, from its launch, with the writer's balance
checks. Part 2a's mainnet journey (records 71 to 84 of `record_lines_mainnet.json`) is the model.
The journal already holds that journey's steps, and part 2b appends the Bitcoin steps that the
address forms need:
1. Kept (records 1 to 33): a five-key `pilot_rules` launch at the pilot's exact caps; owner
   wallets W1 (`bcrt`, base64 evidence) and W2 (anvil); a `limits_changed` that raises both nets
   so `deposit_day` binds first; seat A's credits of 60 and 40 USDT, which reach `deposit_day`
   exactly; seat B's 30 USDT, counted on its own day; a 5 USDT `over_limit`; a removal that
   gives no room back, then a 10 USDT `over_limit`; on the next UTC day, the 5 USDT credited out
   and counted on that day; then the BTC reset (a 100,000-satoshi credit from W1, `deposit_day`
   lowered to 90,000, a 10,000 arrival `over_limit`, the cap restored).
2. Appended: a signed BTC `house_address` (`bcrt`); then seat A's BTC withdrawal to W1,
   authorized with outpoints, prepared as a transaction that pays W1 and sends change to the
   house (both outputs read through rule 4), sent, and completed, with its balance records. The
   generator reuses `deposit_day_plants`' `bitcoin_tx` and its Bitcoin withdrawal steps
   (`check/journal_lines_selftest.py:2321-2345`) with the `bcrt` part. Appending keeps every
   earlier record's position and hash. `mainnet_usdt` and `rehearsal_sepolia` stay byte for
   byte.
The test requires that the whole journal replays, and that the writer's final balances and
`deposit_daily` equal the line checker's replay (values copied from its output). It also plants
three records, each refused with the writer's deposit-day reason: the 5 USDT arrival credited
instead of `over_limit`, the 10 USDT after the removal credited, and the 10,000-satoshi BTC
arrival credited. It fails today at the launch (`REHEARSAL_LATER`). With only that refusal
lifted it still fails, at W1 (`canonical_address` reads `bcrt` as an Ethereum address) and at
the preparation (the script reads as `bc1…`). So it needs every part of rows 1, 2, 8 and 9.

**Snapshot effects.**
- S1. The `pilot` map marks a pilot-rules journal. Every mainnet snapshot carries it. A snapshot
  on a rehearsal rail set may carry it. A snapshot on any other rails never does. The decoder
  and both oracles check this. They cannot tell a rehearsal journal from a test journal on the
  same regtest rails (`snapshot_encoding_4_state.json` is such a test journal and has no map).
  The restore can tell, and `same_terms` compares the object's `is_rehearsal()` with the launch
  record's (row 24). The old text "pilot: present exactly for mainnet rails" stays for the
  mainnet direction, and "pilot: only on mainnet or rehearsal rails" is added.
- S2. No encoding changes. No key is added and no encoding number moves. The encoders already
  choose the mainnet withdrawal and disposition forms by the map's presence
  (`snapshot_encoding_4.py:566`, `882`; `encoding4.rs:1966`). `check/snapshot_encoding_4.md`
  changes its words only: the `pilot` row says "pilot-rules only", and the address paragraph
  ("Mainnet inventory and house addresses use the canonical mainnet address rules") names each
  network's form.
- S3. New fixture `check/snapshot_encoding_4_rehearsal_state.json`, encoded by
  `check/snapshot_encoding_4.py` to `snapshot_encoding_4_rehearsal.hex`: `rehearsal_deposit_day`
  at its `withdrawal_sent` record. That cut holds a live Bitcoin authorization with outpoints, a
  `bcrt` house and wallet, and a non-empty `deposit_daily`, so it reaches rows 26 to 47.
  `check/journal_lines.py` compares it with its own replay (`snapshot_pilot_checks`). `run_doc`
  applies fixtures to every journal of a file today, so it gains a fixture per named journal.
  The Rust test requires the writer's replay to give the fixture's state and the published bytes,
  and the bytes to decode back, as `check_published_cuts` does for mainnet. The `_5` oracle takes
  the same state in encoding 5.
- S4. Testnet4: a Rust test writes and restores a snapshot of `rehearsal_sepolia` at its last
  record before the first sweep, and compares it with full replay. A snapshot after the sweep
  stays held until part 3.
- S5. Byte-identical: `snapshot_encoding_4.hex`, the three mainnet `.hex` files, `_pilot_eth.hex`
  and the four `snapshot_encoding_5_*.hex` files, and `record_lines_format2.json`,
  `record_lines.json` and `record_lines_mainnet.json`. The selftests compare each one.

**Lessons carried from parts 1 and 2a.**
- Every carried value has a restore check that is never skipped on a null side. Part 2b carries
  one new fact, "this is a rehearsal journal", by the map's presence. The restore compares it with
  the launch both ways: a map on a test journal's object is refused, and no map on a rehearsal
  journal's object is refused. Two plants isolate the two places. With (i) missing, a true
  rehearsal snapshot restores as a test journal and then differs from full replay
  (`a_restored_rehearsal_keeps_its_pilot_rules`: the restored ledgers' `is_rehearsal()` and the
  next pilot-rules record's answer equal full replay's). With (ii) missing, a rehearsal
  journal's object with its `pilot` map removed is taken, because the decoder reads it as a test
  journal on the regtest rails and nothing compares it with the launch
  (`a_rehearsal_flag_differing_from_the_launch_is_refused`). The first fails only without (i).
  The second fails only without (ii): with (i) missing, the object still rebuilds as a test
  journal's and (ii) still refuses it. The reverse plant (a test journal's object carrying a
  `pilot` map) needs both places and is kept as a third case.
- Restore work does not grow with journal length. The new check reads only the generation's
  first record, which the restore already reads. `a_restore_reads_no_more_rows_for_a_longer_journal`
  stays green, and the rehearsal restore test uses its row counter.
- Writer, restore scan and line checker agree, each with a planted case. A `bc` W1 in
  `rehearsal_deposit_day` (re-signed), a `tb` house in `mainnet_usdt`, and a `tb` wallet in the
  regtest journal are each refused by the writer's replay and by `journal_lines.py`. The same
  forms planted in the rehearsal and mainnet fixtures are refused by the decoder and both oracles.
  So is the rail's own token as a seat address, and 0x evidence on W1.
- Canonical order of map entries in the encoder matches the decoder. The rehearsal fixture puts
  entries from two families into `owner_wallets`, `rail_flags` and `house_records`. A plant that
  swaps two `owner_wallets` entries is refused by the decoder and both oracles. The Rust encoder
  must write the oracle's bytes, so its `BTreeMap` order is held to the oracle's.

**Tests (part 2b).** Two kinds.

(a) Tests that fail before their change. Each names what makes it red today:
- `each_network_takes_only_its_own_bitcoin_form` (the compatibility table's rows on testnet4 and
  regtest, for `canonical_address`): red because a `tb` or `bcrt` P2WPKH is refused today
  (`custody.rs:998` sends every network but `bitcoin` to the Ethereum form).
- `a_script_reads_as_its_networks_address`: red because a P2WPKH script reads as `bc1…` on
  regtest (`transaction.rs:354`).
- `a_rehearsal_bitcoin_withdrawal_is_authorized_and_prepared_on_its_network` (rows 4, 11, 13,
  14): red at `authorize` ("authorization resource or house address", `ledgers.rs:2466-2468`).
- `a_rehearsal_owner_wallet_takes_its_networks_address_and_base64_evidence` (rows 1, 8, 17): red
  because a `bcrt` W1 is refused as "invalid inventory rail or address" (`ledgers.rs:1928-1931`),
  and with that fixed its base64 evidence as "invalid owner wallet evidence"
  (`ledgers.rs:1933-1934`, `inventory_proof` wants 0x off exactly `bitcoin`).
- `a_rehearsal_house_pair_shares_one_address` (row 10): red because a second, different house
  address on `ethereum-sepolia` is taken (`ledgers.rs:2084` tests only `ethereum`).
- `a_rehearsal_ethereum_origin_is_one_address` (rows 7 and 57): red because a two-entry origin
  on `ethereum-anvil` is taken (`ledgers.rs:1431`).
- `a_rehearsal_journal_enforces_deposit_day` and
  `the_writer_books_plan_1zr_records_in_mainnet_and_rehearsal_journals`: red at the launch
  (`REHEARSAL_LATER`).
- `a_rehearsal_snapshot_restores_to_the_replayed_state` (regtest at the S3 cut, testnet4 at the
  S4 cut) and `the_rehearsal_snapshot_fixture_is_the_writers_bytes`: red at `encoding_4`
  (`REHEARSAL_LATER`).
- `a_restored_rehearsal_keeps_its_pilot_rules` (row 23) and
  `a_rehearsal_flag_differing_from_the_launch_is_refused` (row 24): red as the lessons say.
- `a_pilot_map_on_a_rehearsal_rail_set_is_taken` (rule S1): red because the presence check
  refuses any `pilot` map without a mainnet rail today (`encoding4.rs:2256-2261`). Its companion
  `a_pilot_map_on_rails_that_are_not_pilot_capable_is_refused` (a `tron-nile` state) is refused
  today too, with "pilot: present exactly for mainnet rails". It is red only on the new text,
  "pilot: only on mainnet or rehearsal rails", so it counts as a guard and not as proof of S1.
- The line checker's new plants and fixture checks, both oracles' selftest plants, and
  `check/network_literals_selftest.sh`: each red before its check exists.

(b) Characterisation tests for the parser swap, which pass on today's code:
- `the_mainnet_address_rules_are_unchanged` (every row of the compatibility table on mainnet);
- `every_mainnet_vector_address_passes_through_the_new_predicate_unchanged`;
- `a_tron_test_rail_still_validates_its_withdrawal_address`.
They are the one allowed exception to "every test a change touches fails without its code".
Their job is to prove that the swap to the `bitcoin` crate changes nothing, so they must pass
before it and after it. They are committed in their own commit, before the tests commit of (a)
and before the swap. To show they are not fakes, the builder runs each against a deliberately
wrong build and records that it fails: one that accepts upper case, one that refuses P2TR, one
that accepts P2WSH or P2PKH, and one that drops `withdrawal_address`'s Tron branch.

Rows 5, 12, 15 and 16 (liveness, recovery and killers) and the "same answers" rows 51, 53 to 56
and 58 have no test of their own: a plain send gives the same answer either way. Existing tests
must stay green over them, and the lint in 2b-ii proves no exact name is left.

**The cut: two merges, and no state on main where a rehearsal replays but cannot snapshot**
(Codex review P1, 2026-12-19). The launch refusal stops a new pilot-rules launch, but a writer
started on a database that already holds a rehearsal journal replays it and goes on writing. If
replay were lifted before snapshot, that journal could grow with no snapshot. So both lifts land
in one merge. Every row of the inventory, and every part of a row, belongs to exactly one merge.

Part 2b-i (26 rows). `REHEARSAL_LATER` still refuses at replay and at snapshot, unchanged.
Commits: the characterisation tests (b), then the failing tests of (a) for 2b-i, then the code.
1. `network_family`, `check/networks.py`, `canonical_address` and `bitcoin_script_address`
   through the `bitcoin` crate: rows 1 to 3, 53, 54, 56 and 58. The line checker: rows 48 to 51.
2. The writer: rows 4 to 8 and 10 to 17. The API: row 57.
3. Row 55 whole, in all four readers: the writer's and decoder's `fee_coin`, the line checker's
   and both oracles' `FEE_COIN` and `fee_coin`.
Every (a) test of 2b-i is red before its code and green after, without the lift. The unit tests
call `canonical_address`, `bitcoin_script_address` and `withdrawal_address` directly. The writer
tests start `Ledgers` from the rehearsal vectors' terms with `Ledgers::start`, as
`rehearsal_withdrawal` does today (`crates/fbx-server/src/ledgers/tests/zr.rs:415-440`). That
path never calls `check_pilot_launch` or `encoding_4`, so the refusal does not stand in the way.

Part 2b-ii (32 rows). Commits: the failing tests, then the code.
4. Both lifts together: row 9 at replay and row 18 at snapshot. Then rows 19 to 47 (restore's
   (i) is row 23 and (ii) is row 24) and row 52. Then the vector append, the rehearsal fixture,
   the flip and `a_rehearsal_journal_enforces_deposit_day`.
5. `check/network_literals.py`, its selftest, the CI step and the README row. The lint lands in
   2b-ii because the decoder and oracle rows (26 to 47, 52) can only go red-then-green with a
   rehearsal `pilot` map, which exists only once the snapshot is lifted. A lint that ran in 2b-i
   would fail on them.
Restore's flag (rows 23 and 24) is in 2b-ii, against the coordinator's sketch: its two tests need
a rehearsal snapshot object written by the writer, and `encoding_4` refuses one until the lift.

**Three leftovers of part 2b-i that 2b-ii settles** (review of `q/15c` at `c2555e18`, 2026-12-19).
Each goes in the same 2b-ii commits as the rows: its failing test in the tests commit, its change
in the code commit.
- L1. Part 2b-i kept `canonical_address(rail, address)` and `bitcoin_script_address(script)` and
  added `canonical_address_with_tokens(rail, address, tokens)` and
  `bitcoin_script_address_on(script, network)` beside them. Every non-test caller moves to the
  network-and-token forms: the writer already uses them, and the decoder's four callers move
  under L2 (`rtk proxy grep -rn "canonical_address(\|bitcoin_script_address(" crates/*/src`
  lists them). The two old names stay only as mainnet forms, because their callers are the
  characterisation tests of (b), which must pass untouched and name only mainnet rails.
  `bitcoin_script_address` takes no network, so its type allows only the mainnet form, as
  today. `canonical_address(rail, address)` takes a rail as text, so its type cannot say
  mainnet: it is narrowed to refuse every rail that is not one of `MAINNET_RAILS`. On those three
  rails the journal's token set is Tether's constant alone, which it already refuses, so its
  mainnet answers do not change. The 2b-i tests that call it on a rehearsal rail
  (`network_forms.rs`, `network_scripts.rs`) call `canonical_address_with_tokens` instead. New
  test: `the_tokenless_address_form_is_mainnet_only` (red today: a `bcrt` P2WPKH is taken on
  `BTC/bitcoin-regtest`).
- L2. Row 31 in full: the decoder's four callers of `canonical_address` (house records, seat
  addresses, owner wallets, authorization destinations) refuse the snapshot's token set, Tether's
  constant and every `rails` token, through `canonical_address_with_tokens`. Both oracles'
  `mainnet_address` (rows 32 to 39 and 40 to 47) take the same set and the predicate's families
  from `check/networks.py`. Plants: the rehearsal fixture's rail token as a house address, a seat
  address and an owner wallet, each refused by the decoder and both oracles with "mainnet
  address". The fourth caller, an authorization's destination, has no plant of its own: the
  rehearsal cuts hold only a Bitcoin authorization (an Ethereum withdrawal comes after the first
  sweep, which part 3 snapshots), so a token there is refused by the Bitcoin form before the token
  rule. It calls the same predicate with the same token set.
- L3. Bitcoin owner-wallet evidence. Today it must be canonical base64 of 4 to 1,024 characters.
  A 132-character `0x` string (Ethereum's EIP-191 form) is canonical base64 too, so it is taken
  as Bitcoin evidence. The rule: Bitcoin wallet evidence is a BIP-322 "simple" signature, which
  is the base64 of a consensus-encoded witness stack (BIP 322, "Simple"). Its bytes must decode
  as one witness stack, item count and item lengths as minimal compact sizes, every byte used.
  The repo holds no BIP-322 verifier (`rtk proxy grep -rniE "bip.?322" crates check` finds only
  labels and the check text). The `bitcoin` crate already in the build decodes a witness
  (`bitcoin::consensus::deserialize::<bitcoin::Witness>`, which refuses trailing bytes and
  non-minimal sizes), so the writer uses it, through a new `fbx_journal::is_witness_stack`
  (`fbx-server` depends on `bitcoin` only for its tests). The line checker uses its own `varint`, which the
  transaction parser already uses and which also refuses non-minimal sizes. A `0x` string fails:
  its first byte is `0xd3`, a count of 211 items, more than its 99 bytes hold. This is a form
  check, not a signature check: verifying the signature needs the message and the address's
  script, which plan 1zs leaves to the operators. Test-rules journals do not change: no test
  journal holds an `owner_wallet_added`, and every Bitcoin evidence in the vectors already
  decodes as a witness stack (a scratch script over every `*.json` in `crates/fbx-journal/tests`
  and `check`, 2026-12-19: six Bitcoin owner-wallet evidences, three distinct, each one stack). New tests:
  `a_bitcoin_wallet_evidence_is_a_witness_stack` in the writer (the `0x` string, a stack with a
  trailing byte, and a non-minimal count are refused with "invalid owner wallet evidence"), and
  the line checker plants "a Bitcoin owner wallet whose evidence is an Ethereum signature" and
  "... a witness stack with a trailing byte".
  Review round 1 (Codex, PR #447, P2-1) adds two points.
  - The stack must hold at least one item. An empty stack (`AA==`, the one byte `00`) signs
    nothing, so the writer and the line checker refuse it as evidence. New tests:
    `an_empty_witness_stack_is_not_bitcoin_evidence` in the writer, and the line checker's
    direct check and plant "a Bitcoin owner wallet whose evidence is an empty witness stack".
  - Why the rule applies at replay with no version gate. A historical `owner_wallet_added` whose
    evidence was canonical base64 but not a stack (for example `AAAA`, three zero bytes) would
    now fail replay. No stored journal can hold one, because an owner wallet exists only in a
    pilot-rules journal and no release has let one be written:
    (a) a test-rules journal refuses every owner-wallet record: `inventory_transition` returns
    "pilot records require mainnet" unless the terms are pilot rules
    (`crates/fbx-server/src/ledgers.rs:2677-2679`, called for every pilot inventory record from
    `crates/fbx-server/src/book.rs:590`);
    (b) a mainnet journal's terms reach a writer only through the launch terms file, and
    `launch_terms::read` refuses any mainnet rail (`crates/fbx-api/src/launch_terms.rs:124-127`,
    read at `crates/fbx-api/src/main.rs:1849-1861`), as it has since that file was added
    (`7db13dcb`, #186, 2026-11-24; the line is the same there). A `format_upgrade` cannot name a
    mainnet rail (`crates/fbx-journal/src/record.rs:735`, `chain.rs:123`) and cannot carry
    `pilot_rules`, which only a launch's wire form reads (`record.rs:691-699`);
    (c) a rehearsal journal was refused at launch and at replay from the day `pilot_rules`
    existed (`4feb8b86`, #332: `check_pilot_launch` at its `ledgers.rs:1040-1044`) until this
    merge (`REHEARSAL_LATER`), and every launch of pilot-rules terms is still refused by
    `pilot_launch_refusal` (`crates/fbx-server/src/writer.rs:329-336`, called at `:576` before
    a launch is written; `PILOT_LAUNCH_LATER`, since `1144bbe1`, #341). Staging launches through
    the same writer and the same launch terms file, so it is covered by (b) and (c).

Check: 2b-i's 26 rows (1 to 8, 10 to 17, 48 to 51, 53 to 58) plus 2b-ii's 32 rows (9, 18 to 47,
52) are 58, the inventory's total of changed rows. The "stays" rows (s1, s3 to s7) and the data
tables (d1) change in neither merge.

**Risks and pitfalls.**
- A mainnet journal taking `tb` or `bcrt`, or the reverse. Rule 3's planted cases cover each
  direction in each reader.
- A missed exact-name test, so a regtest rail falls into the Ethereum branch. The lint covers
  it.
- The restore has two separate places to get the flag right, and each can be missed alone:
  (i) rebuilding the terms from the object (row 23) and (ii) comparing them with the launch
  (row 24). Each has its own failing plant (see the lessons).
- The `bitcoin` crate's parser takes upper case and P2PKH, P2SH, P2WSH and P2A forms. Without
  the round trip and type check, it widens the mainnet rule. `the_mainnet_address_rules_are_unchanged`
  pins each case.
- Appending to `rehearsal_deposit_day` changes `record_lines_pilot_eth.json`. Every test that
  reads that file must still pass: `crates/fbx-journal/tests/pilot_eth_lines.rs`,
  `crates/fbx-io/tests/db.rs`, `crates/fbx-io/tests/support/append_cases.rs`,
  `crates/fbx-operator/tests/operator.rs`, `crates/fbx-api/src/launch_terms.rs`,
  `crates/fbx-server/src/ledgers/tests/sweeps.rs`, `deposit_day.rs` and
  `crates/fbx-server/tests/writer.rs`. None may be edited to pass. A count it pins changes only
  if this plan names the count. One does: `crates/fbx-io/tests/db.rs`'s seeded append fuzz
  draws its arrays from every vector line (`append_fixtures` in
  `crates/fbx-io/tests/support/append_cases.rs`), so the ten appended records move
  `APPEND_FUZZ_V21_ACCEPTS` from 6,141 to 6,157 and `APPEND_FUZZ_V21_MULTI_LINE_ACCEPTS` from
  4,233 to 4,249 (measured by `v22_and_v21_agree_on_generated_lines` on server 2, 2026-12-19:
  "6157 V21 accepts, 4249 of them of more than one line"), as part 2a's appended journey moved
  them from 6,138 and 4,230 (#443). The test's other checks (V21 and V22 agree on every array)
  stay as they are.
- `run_doc` applying a fixture to all three pilot-eth journals would fail the two it does not
  belong to.

**Not in part 2b.** Ethereum state in the snapshot and the S3 and S4 holds (part 3). The
pilot-rules launch (plan 1zr S6). The staging deployment itself. The writer and the custody
adapter's testnet4 flows beyond replay.

**Size.** About two builder sessions: part 2b-i is one (about 1 day), and part 2b-ii is the
other (about 1 day, the larger half). Each is one merge.

### Slice 15, part 3: Ethereum state in the snapshot (plan, 2026-12-19)

Class A (money, the journal, custody). Plan 1zr section 9 gives part 3 the end of S5: "Part 3
writes the four keys from the Rust encoder, lifts the S3 and S4 holds (a house operation, a
record booked from a receipt's gas) and runs S5's tests". After part 3 a pilot-rules journal that
holds sweeps, top-ups, failed executions and receipt gas is written to a snapshot and restored
from it, and the restore equals full replay for every one of these values, in Rust and in the
independent Python checker. `PILOT_LAUNCH_LATER` (`crates/fbx-server/src/writer.rs:312`) stays:
it belongs to plan 1zr's S6. Part 3 is stacked on part 2b-ii, which lifts the rehearsal refusal
at replay and at snapshot; every file:line below is on the head of `q/15d` (c2555e18, part 2b-i),
and the builder reads each place again after rebasing on 2b-ii.

**Where the state lives today.** The encoders and decoders named here are in `fbx-server`, not
`fbx-journal`: `crates/fbx-server/src/encoding4.rs` (the decoder), `crates/fbx-server/src/ledgers/state4.rs`
(the writer's encoder and the object reader), `crates/fbx-server/src/restore4.rs` (the restore) and
`crates/fbx-server/src/ledgers/history.rs` (the restore's booking of custody records). Two holds stand:
`Ledgers::snapshot_hold` (`ledgers.rs:5024-5037`) refuses a snapshot while the journal holds a
house operation (`holds_house_operation`, `ledgers.rs:2343-2348`) or a record booked from a
receipt's gas (`holds_receipt_gas`, `ledgers.rs:5017-5019`). The writer applies it before encoding
(`snapshot.rs:31`, `40` and `44-50`, through `book.rs:624-627`), and the restore applies it after its scan
(`restore4.rs:151-154`). The restore scan already reads every record of the three plan 1zr kinds
(`CUSTODY_KINDS`, `restore4.rs:25-67`), but its booking refuses them by `ZR_LATER`
(`history.rs:413-419`), so a restore over a house operation is refused before the hold.

#### 3.1 The state to add

The `pilot` map's plan 1zr keys were written into the schema in plan 1zr's S0
(`check/snapshot_encoding_4.md:110-113`, `137-148`) and both oracles encode them today, all four or
none (`check/snapshot_encoding_4.py:629`, `682-694`, `869`). The Rust decoder does not know them:
its `pilot` map takes exactly plan 1zs's keys (`encoding4.rs:1635-1682`), and `cmap` refuses any
other key set (`encoding4.rs:305-324`). Part 3 makes the Rust encoder write them, the Rust decoder
read them, and all three readers require them in every `pilot` map.

The `pilot` map's canonical order is the schema's table order, which `cmap` writes as given
(`encoding4.rs:318-322`): `owner_wallets`, `enrolled`, `rail_flags`, `house_records`,
`authorizations`, `highest_fence`, `launch_hash`, then plan 1zr's four, then plan 1zs's
`clock_high`, `deposit_day`, `deposit_daily`.

| Value (position) | Encoding and bounds | Rust state today | Records that change it |
| --- | --- | --- | --- |
| `house_operations` (8th key) | pairs [`id`, map] rising by id; `id` a uint below the snapshot's sequence. Map in order: `kind` (`sweep` or `top_up`), `client_id` (uint 0 to 2^53 − 1, unique among house operations), `rail` (a `USDT` rail of the Ethereum family for a sweep, an `ETH` one for a top-up), `address` (the sweep's source or the top-up's destination: a canonical address of the rail's network, not a token of the journal, and bound to a seat on that network), `amount` (1 to 2^126), `sweep` (null for a sweep; for a top-up the id of a sweep on the same network with a lower id), `state` (a withdrawal's states), then a mainnet withdrawal's attempt fields with the gas below | `Ledgers::withdrawals` entries whose `operation` is `Sweep` or `TopUp` (`ledgers.rs:207-248`); their client ids in `house_client_ids` (`ledgers.rs:78`) | `sweep_requested`, `top_up_requested`; every attempt kind that names the id; `attempt_execution_failed` (state) |
| `executions` (9th) | arrays [`id`, `attempt`, `occurrence`, map] rising by the three. Map: `txid` (32 bytes), `block`, `gas`, `network_fee` (gas used times effective price, at most 2^126 and at most the attempt's prepared `network_fee`), `live` (bool), `state_before` (`sending` or `in_flight`), `untouched` (bool: live and no later record named the operation; open question 1) | `executions` (`ledgers.rs:81`, `Execution` at `388-399`, which keeps `before` and `touched`) | `attempt_execution_failed` adds; `withdrawal_reopened` naming it ends it; any later record of the operation clears `untouched` |
| `indices` (10th) | pairs [`network`, next index] rising by network: exactly one per Ethereum-family network of the snapshot's rails; next index 1 to 2^31, equal to one plus the `custody.addresses` entries on that network's rails | none: derived from the bindings (`check_seat_index`, `ledgers.rs:2394-2420`; plan 1zr S2 build choices: "S5's `indices` must equal that count") | `deposit_address` on an Ethereum rail |
| `sender_nonces` (11th) | arrays [`network`, `address`, nonce] rising by network then address; nonce 0 to 2^53 − 1; one entry per (network, sender) that has consumed a nonce, none otherwise; the value is the highest consumed nonce | none: derived by `consumed` (`ledgers.rs:4257-4300`) over `sender` (`ledgers.rs:4233-4252`) | live completions, paid-twice records, resolutions, failed executions and our failure spenders; their reopenings and reversals |
| `gas` on each `completions` and `paid_twice` entry (custody withdrawals and house operations) | a gas map (`used` at least 21,000, `effective_price` at least 1, their product the entry's `network_fee`, at most the attempt's prepared `network_fee`) on an Ethereum rail; null on a Bitcoin rail | `receipt_gas` (`ledgers.rs:84`), kept for every receipt with gas (`book.rs:1642-1644`, `1859-1861`) | `withdrawal_completed`, `withdrawal_paid_twice` |
| `gas` on each `resolutions` entry | a gas map on an Ethereum rail; null on a Bitcoin rail (schema change, below) | `receipt_gas`, but kept only when the fee is below the bound (`ledgers.rs:4662-4667`) | `attempt_resolved` |
| `gas` on each Ethereum failure-proof spender | a gas map, or null for a spender that is not our unbooked attempt; the failure's `network_fee` is the sum over distinct non-null spenders | only a set of (id, occurrence) (`gas_failures`, `ledgers.rs:86`; `note_gas_failure`, `ledgers.rs:5011-5013`): the spenders' gas is lost | `withdrawal_failed` |

What is not carried, because the restore derives it from what is: a seat's sweepable amount
(`sweepable`, `ledgers.rs:2368-2392`), the top-up caps, and a seat's ETH for the sweep-cancel gate.
`a_restore_rebuilds_the_seat_balance_a_sweep_cancel_needs` (`ledgers/tests/sweeps.rs:2120`)
already requires the restore to rebuild the last one. House operations' authorizations are already
in `authorizations`: `authorizations_value` walks every operation (`state4.rs:789-830`).

**Schema changes, from reading the writer against S0's text.**
- A resolution's `gas` is a gas map on an Ethereum rail and null on a Bitcoin rail. S0 wrote "a
  gas map" (`check/snapshot_encoding_4.md:140`) and the oracle requires one
  (`snapshot_encoding_4.py:737-738`), but a pilot-rules journal keeps a Bitcoin resolution of an
  ambiguous withdrawal in record format 2's form: the writer refuses gas on it
  (`ledgers.rs:4602-4604`, `BITCOIN_RESOLUTION`). Without the change such a journal could never
  snapshot.
- `executions` gains `untouched` (open question 1).
- `indices` holds one entry per Ethereum-family network of the rails, and `sender_nonces` one per
  sender with a consumed nonce. S0 left both counts open.
- The network names in `indices` and `sender_nonces` come from `check/networks.py` (part 2b), not
  the literal list at `snapshot_encoding_4.py:689` and `691`.

**No new encoding number (the upgrade rule).** An older reader must refuse a new object, never
misread it.
1. A `pilot` map exists only in a pilot-rules journal's snapshot, and no pilot-rules journal has
   launched: every release refuses the launch (`pilot_launch_refusal`, `writer.rs:327-336`), and
   part 3 keeps that refusal. So no stored object and no journaled snapshot digest names a
   `pilot` map, as part 1 found for plan 1zs's group.
2. The pilot's release (2c55531e) refuses the new map by its key set. Its `cmap` requires exact
   keys (`rtk proxy git show 2c55531e:crates/fbx-server/src/encoding4.rs`, lines 305-324), and its
   `pilot` map lacks even part 1's `clock_high` (the same file has `launch_hash` at line 1672 and
   no `clock_high`). Part 2b-ii's release, the one before part 3, refuses it too: four extra keys
   fail `cmap`, and so does `gas` in a `completions` entry (`encoding4.rs:1380-1406`). A refused
   object is passed over and the writer replays, so nothing is misread.
3. Test journals do not change. A test journal has no `pilot` map, and `gas` is written only
   beside the four keys. So `snapshot_encoding_4.hex` and the four `snapshot_encoding_5_*.hex`
   fixtures stay byte for byte, and `check/upgrade_rehearsal.py` from 2c55531e (U17 to U27, on the
   pilot's test journal) passes unchanged. The builder runs it once on the final merge and
   records the exit code.
4. Encoding 5 shares the map and the hold (`snapshot.rs:39-43`), so it needs no number either.

So the `pilot` map of encoding 4 (and 5) is extended in place, as part 1 extended it.

#### 3.2 Restore rules: refuse, never repair

The decoder and both oracles check each value on the bytes alone. The restore then checks each
value against the journal's records. No check is skipped when a side is null or absent, with
one stated exception until merge B: an object of the old form, which lacks plan 1zr's whole group
(review round 2, below).

- **Decoder and oracles (on the object).**
  - `house_operations`: the map rules of 3.1; a top-up's `sweep` names a sweep, on its network,
    with a lower id; `address` is a seat address of that network (`custody.addresses`) and not a
    token of the journal's token set (part 2b, rule 5); the operation's attempts, broadcasts,
    completions, failures and resolutions pass every per-withdrawal check a mainnet withdrawal
    passes (`custody_consistent`, `encoding4.rs:2856-2894`; `snapshot_encoding_4.py:1052-1180`).
    Its authorizations follow plan 1zr check 4: a sweep's send or bump pays the house of its
    network the sweep's amount, a top-up's pays its destination, a cancel of either pays zero to
    the operation's sender. Today the readers look every authorization up among
    `custody.withdrawals` and require a cancel to pay a house address
    (`encoding4.rs:2709`, `2715`; `snapshot_encoding_4.py:990-992`).
  - Live authorizations reserve a nonce per (network, sender), not per network (plan 1zr check 5).
    Today the readers key Ethereum reservations by network (`encoding4.rs:2735`;
    `snapshot_encoding_4.py:996-998`), which refuses a seat's sweep at nonce 0 beside a house
    withdrawal at nonce 0.
  - `executions`: each names an operation the snapshot holds, a prepared `send` or `bump`
    attempt of it, and an occurrence. A live one has no live completion, paid-twice record or
    resolution of its attempt ("a failed execution of an attempt with a live outcome", the
    writer's `LIVE_OUTCOME`, `ledgers.rs:421`). `network_fee` is the gas product and at most
    the attempt's prepared `network_fee`.
  - Every gas map: product equal to its record's `network_fee`, at most the attempt's prepared
    `network_fee`; null exactly on a Bitcoin rail. Under pilot rules a resolution's fee is its gas
    product, on any Ethereum-family rail. This replaces spec 1m's "resolution fee differs from
    prepared attempt" and "`USDT/ethereum` only" for pilot-rules snapshots
    (`encoding4.rs:2997-3004`; `snapshot_encoding_4.py:1113-1116`; part 2b's row s1 said these wait
    for part 3). A failure's `network_fee` is the sum of its distinct non-null spenders' gas.
  - `indices` and `sender_nonces` are recomputed from the object itself (the seat addresses; the
    operations, their authorizations' nonces and their live final records) and must be equal.
  - Conservation counts house-operation gas and executions. O(ETH) gains the fee of every live
    completion, paid-twice record, failure and `not_paid` resolution of a house operation, and of
    every live execution; O never counts a house operation's `amount` (plan 1zr section 4,
    "Conservation"). Today `outflow` reads only `custody.withdrawals` (`encoding4.rs:3491-3521`;
    `snapshot_encoding_4.py:1235-1245`).
  - The decoder checks gas against the prepared bound, not each factor against the transaction's
    gas limit and max fee: that needs the EIP-1559 decode, which the writer did when it booked the
    record, and the restore's equality with the scan covers it.
- **Restore (against the journal).** The scan books every plan 1zr record with the writer's own
  functions, as replay does, instead of refusing it (`history.rs:396-426`). `history_parts`
  (`history.rs:655-681`) gains, for a pilot-rules journal, `house operations`, `executions`,
  `indices` and `sender nonces`, and its `withdrawals` part holds only user withdrawals. The gas
  inside completions, paid-twice records, resolutions and spenders is part of those values. For
  each part the object's value must equal the scan's, else "its custody {name} differ from what
  the journal's records give" (`history.rs:542-547`). For `indices` and `sender_nonces` the scan's
  side is the value its ledgers derive, so a carried value that the object's own state also gives,
  but the journal does not, is refused. `fill_from` (`history.rs:532-586`) then also takes
  `house_client_ids` and the spenders' gas from the scan. It does not today, so a restored writer
  would answer a repeated `sweep_requested` as new. An operation, execution or gas entry the scan
  holds and the object lacks is refused, and so is the reverse.
- **The two forms until merge B (review round 2).** The writer writes the old form (plan 1zs's
  group, no plan 1zr key) until B. An old-form object restores today, and the scan derives an
  `indices` entry for every Ethereum network even at next index 1, so comparing the new parts with
  an old-form object would refuse it. So the restore tells the two forms apart, and only by the
  group. The decoder takes plan 1zr's four keys all together or not at all (row 26, as the oracles'
  `PILOT_RULES` flag, `snapshot_encoding_4.py:869`). `restore_pilot` records which form it read, by
  whether the map holds `house_operations`.
  - **New form** (the four keys present): every part above is compared, `house operations`,
    `executions`, `indices`, `sender nonces` and `receipt gas`, each to equality, none skipped.
  - **Old form** (no plan 1zr key), from merge A2 until B: those five parts are not compared. The
    object holds none of them, so nothing it holds goes unchecked. `fill_from` takes them from the
    scan. Every value the object does hold is compared as today: users' withdrawals, addresses,
    authorizations, plan 1zs's group and the rest of `history_parts`. Such an object cannot bring
    a house operation or kept gas into a restored writer that the writer would not snapshot,
    because `snapshot_hold` then judges the scan's values after `fill_from` and refuses
    (`restore4.rs:151-154`).
  - **From B** the old form is refused at decode ("pilot: keys", row 51). No stored object has it,
    because no pilot-rules journal has launched (row s5). The legacy branch goes in B with it
    (row 42b).
- **Scan cost (review round 1).** The claim is narrower than "no more rows". Today a restore
  over a house journal stops early. The scan fetches the first page of every kind
  (`restore4.rs:225-232`), and booking returns at the first plan 1zr record it refuses
  (`history.rs:413-419`), so later pages are never fetched. After merge A2 the scan books that
  record and runs on through the rest of the generation's custody records, so it fetches more
  pages than today's refused restore did. What part 3 keeps is the scan's existing bound. A
  restore reads each custody record of the generation through the cut once, in pages of at most
  `REPLAY_CHUNK` (1,000, `crates/fbx-budget/src/lib.rs:122`) per kind. Besides those it makes only
  the reads before and after the scan that part 3 does not change (`restore4.rs:76-172`). That
  cost grows with the custody history, as it does today for a journal without house operations.
  Part 3 adds no query and no range scan. Signer recovery of an Ethereum preparation costs CPU,
  not rows. `a_restore_over_a_long_custody_history_reads_each_custody_record_once` (merge A2)
  builds a house journal with a short and a long custody history: 1 and 1,100 sweep cycles
  (credit, sweep, top-up, both completed with gas), the long one past `REPLAY_CHUNK` in several
  kinds. It counts the rows and pages the scan reads, with the counter of
  `a_restore_reads_no_more_rows_for_a_longer_journal` (`ledgers/tests/expiry.rs:1589`). The rows
  must equal the custody records through the cut. The pages must equal the sum over the 41 kinds of
  each kind's records divided by `REPLAY_CHUNK`, rounded down, plus one (a short page ends a
  kind, `restore4.rs:228`). In A2 the restore then stops at the hold, after the scan, so the count is the
  scan's.

#### 3.3 The inventory (file:line on c2555e18)

The search covered every use of `snapshot_hold`, `holds_house_operation`, `holds_receipt_gas`,
`receipt_gas`, `gas_failures`, `house_client_ids`, `executions`, `ZR_LATER`,
`AUTHORIZATION_TIMES_LATER`, `PILOT_RULES`, `house_operations`, `sender_nonces` and `indices` in
`crates/fbx-server/src`, `crates/fbx-server/tests`, `crates/fbx-api/src` and the three Python
checkers, and every test text that names "S5" or "its pilot map". "Stays" gives the reason.

| # | Place | Today | Becomes | Merge |
| --- | --- | --- | --- | --- |
| 1 | `check/snapshot_encoding_4.md:110-113`, `138-142` (the keys and the gas rules) | S0's text | 3.1's schema changes and 3.2's checks, in words | A1 |
| 2 | `snapshot_encoding_4.py:663-671` `house_operation` | kind, rail and sweep form only | 3.2's house-operation rules | A1 |
| 3 | `snapshot_encoding_4.py:674-680` `execution` | gas product only | `untouched`; fee at most the bound | A1 |
| 4 | `snapshot_encoding_4.py:682-694` `pilot_rules_fields` | literal network list | `check/networks.py`; the one-per-network and one-per-sender counts | A1 |
| 5 | `snapshot_encoding_4.py:735-740` `resolutions` | gas always a map | map on Ethereum, null on Bitcoin | A1 |
| 6 | `snapshot_encoding_4.py:934-1050` `pilot_consistent` (with `985-1000`) | authorizations of withdrawals only, reserved by network | house operations' authorizations and terms; reservation per sender; `indices`, `sender_nonces` and `executions` recomputed | A1 |
| 7 | `snapshot_encoding_4.py:1052-1180` `custody_consistent` (with `1088`, `1113-1116`) | per-withdrawal checks; spec 1m's resolution rule | the same checks on house operations; gas checks; the pilot-rules resolution rule | A1 |
| 8 | `snapshot_encoding_4.py:1235-1245` (outflow) | withdrawals only | 3.2's conservation | A1 |
| 9-15 | `check/snapshot_encoding_5.py:678-686`, `689-695`, `697-709`, `750-755`, `943-1059` (with `994-1009`), `1061-1189` (with `1097`, `1122-1125`), `1244-1254` | the same seven | the same | A1 |
| 16 | `check/journal_lines.py:2800-2895` `snapshot_pilot_checks` | compares no plan 1zr value | five checks: "snapshot house operations match replay", "snapshot executions match replay", "snapshot indices match replay", "snapshot sender nonces match replay", "snapshot receipt gas matches replay" | A1 |
| 17 | `journal_lines.py:2899-2954` (`run_doc`, `check_pilot_eth`) | part 2b-ii's one rehearsal fixture | the two new fixtures, each on its own journal | A1 |
| 18 | `check/journal_lines_selftest.py:1902` (`pilot_eth_doc`, `--write-pilot-eth`) | three journals | the appended journeys (3.4) | A1 |
| 19 | `crates/fbx-journal/tests/record_lines_pilot_eth.json` | 90, 32 and 33 records (plus 2b-ii's appended Bitcoin steps) | generator output with the appends; earlier records byte for byte | A1 |
| 20 | new `check/snapshot_encoding_4_house_state.json` and `_house.hex`, `check/snapshot_encoding_4_rehearsal_house_state.json` and `_rehearsal_house.hex`, `check/snapshot_encoding_4_mainnet_early_zr_state.json` and `_mainnet_early_zr.hex` (review round 2: record 29 of `record_lines_mainnet.json` in the new form; before any receipt, so it needs no gas); the made-up `snapshot_encoding_4_pilot_eth_state.json` and `.hex` | two new; the made-up one without `untouched` | 3.4's two cuts, values from the line checker's replay; the made-up one gains `untouched` (open question 1) | A1 |
| 21 | `check/snapshot_encoding_4_selftest.py:505-540` `pilot_rules_tests` | S0's plants | 3.4's plants | A1 |
| 22 | `check/snapshot_encoding_5_selftest.py:122-138` (its plant list) | no plan 1zr plant | the same plants in encoding 5 | A1 |
| 23 | `encoding4.rs:1316-1338` `proof`, `1407-1422` `failures` | `block`, `txid` | spender `gas` on an Ethereum rail under pilot rules | A1 |
| 24 | `encoding4.rs:1380-1406` `settled` | no `gas` | `gas` under pilot rules | A1 |
| 25 | `encoding4.rs:1476-1509` `resolutions` | no `gas` | `gas` under pilot rules | A1 |
| 26 | `encoding4.rs:1635-1682` `pilot` | plan 1zs's keys only | plan 1zr's four between `launch_hash` and `clock_high`, all or none | A1 |
| 27 | `encoding4.rs`, new `house_operation`, `execution`, `indices`, `sender_nonces` beside `withdrawal` (`1724`) | none | the oracle's grammar | A1 |
| 28 | `encoding4.rs:1965-1996` `snapshot` | `mainnet` from the map's presence | also a pilot-rules flag from the four keys, as the oracle's `869` | A1 |
| 29 | `encoding4.rs:2378-2428` `positions_consistent` (`2406`, `2412`) | withdrawal ids and client ids | house-operation ids before the position; their client ids unique | A1 |
| 30 | `encoding4.rs:2430-2520` `pilot_consistent` | plan 1zs's checks | `indices`, `sender_nonces`, `executions` recomputed; house-operation rules | A1 |
| 31 | `encoding4.rs:2650-2744` `collect_authorizations` (`2709`, `2715`, `2735`) | withdrawals only, reserved by network | house operations, their terms, reservation per sender | A1 |
| 32 | `encoding4.rs:2856-2894` `custody_consistent` | withdrawals | also house operations | A1 |
| 33 | `encoding4.rs:2997-3004` (in `mainnet_attempts_consistent`) | spec 1m's resolution rule (part 2b row s1) | the pilot-rules resolution rule | A1 |
| 34 | `encoding4.rs:3068` `settled_consistent`, `3164` `failures_consistent` | no gas | gas products and sums | A1 |
| 35 | `encoding4.rs:3491-3521` `outflow` | withdrawals only | 3.2's conservation | A1 |
| 36 | `state4.rs:1274-1290` `outcomes_of`, `1415` `resolutions_of` | no gas read | gas read into the object's `receipt_gas` | A2 |
| 36b | `state4.rs:1384` `failures_of` | no spender gas read | each spender's gas read into row 38's map | B |
| 37a | `state4.rs:476-479` (the head of `restore_pilot`) | reads plan 1zs's keys and ignores any other | refuses a map that holds plan 1zr's group: "a pilot map in plan 1zr's form waits for its restore checks (plan 1zs slice 15 part 3, merge A2)"; `snapshot::restore` passes the object over (review round 2); a start then replays and fails at the snapshot record (3.5, review round 3) | A1 |
| 37 | `state4.rs:476-564` `restore_pilot` | row 37a's refusal | the refusal goes; `house_operations` into `withdrawals` and `house_client_ids` before `restore_authorizations` (`548`), `executions`, the carried `indices` and `sender_nonces`; records the form read | A2 |
| 38 | `ledgers.rs:86`, `5011-5013`; `book.rs:2030-2046` | `gas_failures` a set | each failure's spenders' gas kept by txid | B |
| 39 | `ledgers.rs:4662-4667` (in `resolve`) | gas kept only below the bound | gas kept for every resolution with a receipt | B |
| 40 | `history.rs:396-426` `book_receipt` | `ZR_LATER` for every plan 1zr record but an address, a resolution and a gas-free receipt | books each through the writer's functions | A2 |
| 41 | `history.rs:532-586` `fill_from` | does not take `house_client_ids` | takes them from the scan | A2 |
| 41b | `history.rs:578-580` (in `fill_from`) | takes `gas_failures`, a set | takes and compares row 38's spender gas | B |
| 42 | `history.rs:655-681` `history_parts`, `history.rs:532-548` `fill_from`'s comparison | no plan 1zr part | 3.2's four parts and a `receipt gas` part (the object's `receipt_gas` against the scan's, as maps), compared for a new-form object and skipped for an old-form one (3.2); `withdrawals` only users' | A2 |
| 42b | the old-form branch of row 42 | skips the five parts for an old-form object | removed: the decoder refuses the old form from B | B |
| 43 | `writer.rs:315-336`, `lib.rs:27` | `AUTHORIZATION_TIMES_LATER` beside `PILOT_LAUNCH_LATER` | the constant and its export go; the refusal names S6 alone | A2 |
| 44 | `crates/fbx-server/tests/writer.rs:18403` `a_pilot_rules_launch_waits_for_slice_15s_authorization_times` | asserts the authorization-times text | renamed `a_pilot_rules_launch_waits_only_for_slice_s6`: the text names S6 and not slice 15 | A2 |
| 45 | `state4.rs:145-162` `settled`, `188-250` `withdrawal`, `252-276` `resolutions_value`, `278-320` `failures_value` | no gas | gas under pilot rules | B |
| 46 | `state4.rs:847-865` `pilot_value` | plan 1zs's keys | the four keys in order | B |
| 47 | `state4.rs:964-989` `withdrawals_value` | every operation, a house operation with client id 0 | user withdrawals only; new `house_operations_value`, `executions_value`, `indices_value`, `sender_nonces_value`, used by row 42 in A2 and by `pilot_value` (row 46) in B. Its output changes only for a state holding a house operation, which the hold refuses until B | A2 |
| 48 | `ledgers.rs:2343-2348`, `5015-5037` | `holds_house_operation`, `holds_receipt_gas`, `snapshot_hold` | removed | B |
| 49 | `book.rs:624-627`, `snapshot.rs:31`, `40`, `44-50` | the writer's hold | removed | B |
| 50 | `restore4.rs:151-154` | the restore's hold | removed | B |
| 51 | `encoding4.rs:1635-1682`, `snapshot_encoding_4.py:868-869`, `snapshot_encoding_5.py:883-884`, `check/snapshot_encoding_4.md:132-134`, `137`, `143-145` | the four keys all or none | required beside plan 1zs's group; a map without them is refused ("pilot: keys") | B |
| 52 | `snapshot_encoding_4_selftest.py:559-567` and `snapshot_encoding_5_selftest.py:117-121` | plan 1zs's group without plan 1zr's four is the control the encoder takes | that form becomes a plant refused by "pilot: keys" | B |
| 53 | `check/snapshot_encoding_4_mainnet_state.json`, `_mainnet_early_state.json`, `_mainnet_edge_state.json` and their `.hex`; `_mainnet_early_zr_state.json` and its `.hex` | plan 1zs's form; the A1 copy of record 29 in the new form | the four keys and the gas, values from the line checker's replay; the regenerated early fixture must equal the A1 copy byte for byte, which a new selftest check compares; the copy stays, so no test that reads it is touched in B | B |
| 54 | `crates/fbx-server/src/encoding4/tests.rs:1510` `check_published_cuts` | mainnet cuts | also the two house fixtures | B |
| 55 | hold markers: `ledgers/tests/sweeps.rs:1467`, `1826`, `2120` (its `2174`), `2406`, `2448`, `3359`; `tests/writer.rs:11546` | assert a hold | flipped (3.4) | B |
| 56 | `README.md` Verify | none | one row: "A pilot-rules snapshot holding house operations restores to full replay" | B |
| s1 | `ledgers.rs:1101` `ZR_LATER` | used at `ledgers.rs:2178` for a plan 1zr kind the writer does not know | stays | none |
| s2 | `ledgers.rs:821-837` `resolvable`, `journal_lines.py:2292-2299` | the writer's and checker's resolution rules | stay: already plan 1zr's | none |
| s3 | `state4.rs:789-830` `authorizations_value` | walks every operation | stays | none |
| s4 | `restore4.rs:25-67` `CUSTODY_KINDS` | holds the three kinds | stays | none |
| s5 | `writer.rs:312` `PILOT_LAUNCH_LATER`; `crates/fbx-api/src/launch_terms.rs:286`; `tests/writer.rs:18354` | the launch refusal | stays until S6 | none |

Check (review round 2): merge A1 holds rows 1 to 35 and 37a (36 rows, rows 9 to 15 counted one
each). A2 holds rows 36, 37, 40, 41, 42, 43, 44 and 47 (8 rows). B holds rows 36b, 38, 39, 41b,
42b, 45, 46 and 48 to 56 (16 rows). That is 60 changed rows, each in one merge. Rows 37a and 37,
and rows 42 and 42b, touch the same function in different merges, each with its own content. Rows
s1 to s5 change in none. B holds every row that keeps a value dropped today (36b, 38, 39, 41b).

#### 3.4 Tests

Every test is named by its outcome. "Red" names what makes it fail on the code before its merge.

**Vectors.** `check/journal_lines_selftest.py --write-pilot-eth` appends, keeping every earlier
record's position and hash:
- `rehearsal_sepolia` (testnet4 and Sepolia, chain id 11,155,111, the rail's token) continues
  after its record 32 with `mainnet_usdt`'s journey from its record 37 in rehearsal form (the
  three substitutions of plan 1zr section 3): a second credit and sweep, a send that reverts
  (`attempt_execution_failed`), a re-send at a new nonce, completed with gas; a user USDT
  withdrawal on Sepolia whose house nonce follows the top-up's; a paused rail, an
  `attempt_resolved` with gas, the rail resumed; a sweep that fails with spender gas; a
  `withdrawal_reopened` of the failed execution and its re-inclusion (which `mainnet_usdt` lacks:
  needed for 1zr's wrong build "restore executions as live after their reopening"); a
  `deposit_removed` and a `reconciliation`.
- `rehearsal_deposit_day` (regtest and Anvil, chain id 31,337), after part 2b-ii's Bitcoin
  steps: a USDT house pair on `ethereum-anvil`, one sweep with its top-up, both completed with
  gas, so a third network name carries `indices` and `sender_nonces`.
- `mainnet_usdt` stays byte for byte.

**Fixtures** (Python-encoded; the Rust writer must give the same bytes). `_house`:
`mainnet_usdt` at record 51, after its failed execution. It holds an open sweep, a live
execution, a reopened and recompleted top-up and receipt gas. `_rehearsal_house`:
`rehearsal_sepolia` right after the appended `withdrawal_reopened` of the failed execution (an
ended execution beside a live one, both nonce sets). Values come from the line checker's replay,
never from reasoning, as part 2a's fixtures do.

(a) Tests that fail before their merge.

Merge A1 (both readers, Python and Rust together; the holds stand):
- The line checker's five new comparisons on both fixtures. Red: the checks do not exist. Each
  has a plant in `journal_lines_selftest.py` that changes one value in a fixture and fails by that
  check's name.
- Plants in both encoding selftests, each refused by its own check text: a top-up naming another
  top-up; a top-up on another network than its sweep; a house operation whose `address` is not a
  seat address of its network; one whose `address` is the rail's token; two house operations
  with one `client_id`; an execution naming no operation; an execution of a cancel attempt; a live
  execution beside a live completion of its attempt; an execution fee above its attempt's bound;
  `indices` missing a network, with an extra network, or one off; `sender_nonces` one off, and an
  entry for a sender with nothing consumed; a completion whose gas product is not its fee; a gas
  map on a Bitcoin completion; a null gas on an Ethereum resolution and a gas map on a Bitcoin
  one; a failure whose fee is not its spenders' distinct gas; the ETH house left whole after an
  execution (conservation); a sweep's send paying a seat. Two controls are taken: a Bitcoin
  ambiguous resolution with null gas, and a seat's sweep at nonce 0 beside a house withdrawal at
  nonce 0. Each control is red today ("gas: None is not a map"; "live resource reserved by another
  withdrawal").
- Both new fixtures encode to their `.hex` and pass the line checker. Red: they do not exist.
- `the_decoder_takes_the_oracles_plan_1zr_fixtures`: `snapshot_encoding_4_pilot_eth.hex`, `_house.hex`
  and `_rehearsal_house.hex` decode and encode back to the same bytes. Red: "pilot: keys"
  (`encoding4.rs:1635-1682`). In the same merge as the fixtures, so the oracles and the Rust
  decoder agree on every published byte from the merge on (review round 1).
- `the_decoder_refuses_each_planted_plan_1zr_state`: every plant above, read from
  `check/snapshot_encoding_4_selftest.py --dump` as part 2a does, is refused with the oracle's text.
  Red: refused, but by "pilot: keys", and the test asserts the text.
- `a_new_form_object_is_passed_over_until_its_restore_checks` (review round 2, row 37a; review
  round 3: at the restore function, not at `Writer::start`). The journal database holds
  `record_lines_mainnet.json` through record 29 and no snapshot record. `restore4::restore` with
  the decoded `_mainnet_early_zr` object returns the refusal of row 37a's text (an `Ok(Err)`,
  which `snapshot::restore` reports as passed over). Red: today the decode refuses it ("pilot:
  keys"), so the asserted reason differs. Decode-level acceptance in A1 serves only the agreement
  of the Rust decoder with the oracles.

Merge A2 (the restore scan; the holds stand; no value kept that is dropped today):
- `a_restore_scan_books_every_plan_1zr_record_as_replay_does`: `book_history` over each pilot-eth
  journal's custody records gives the history parts, executions and receipt gas of full replay,
  with the writer's own keeping rule (a resolution at its bound keeps no gas, as
  `ledgers.rs:4662-4667` today). Red: `ZR_LATER` at the first `sweep_requested` (`history.rs:414`).
- `an_object_differing_from_the_journal_in_any_plan_1zr_value_is_refused`: `fill_from` with the
  `_house` object against the scan takes it, and refuses each of five plants by part name (a
  house operation's amount, an execution's gas, an index, a sender nonce, a completion's gas).
  Red: no such part.
- `a_restore_over_a_long_custody_history_reads_each_custody_record_once` (3.2). Red: the restore
  stops at `ZR_LATER` after the first pages, so its count is not the custody records'.
- `a_house_object_is_refused_by_the_hold_while_it_stands` (review round 1; review round 3: at
  the restore function). The journal database holds `mainnet_usdt` through record 51 and no
  snapshot record. `restore4::restore` with the decoded `_house` object returns the hold's text,
  after `fill_from` (`restore4.rs:151-154`). Red: after A1 it returns row 37a's text first.
- `a_pilot_rules_launch_waits_only_for_slice_s6` (row 44). Red: the text names slice 15.
- `a_new_form_object_without_house_operations_restores` (review round 2; A1's
  `a_new_form_object_is_passed_over_until_its_restore_checks`, flipped and renamed; review round
  3: at the restore function). Over the same database, `restore4::restore` takes the object. The
  rest of `record_lines_mainnet.json` is then replayed after it, as `restored_then` does
  (`sweeps.rs:3331-3356`), and the encoded state equals full replay's. Red: row 37a's refusal.
- `a_new_form_object_with_one_wrong_value_is_refused` (review round 2): `restore4::restore`, not
  `fill_from` alone, over a database with no snapshot record, refuses each of two planted `_house` objects by part name. Both plants are
  internally consistent, so the decoder takes them, and both are refused before the hold. The
  first raises a sweep's `amount` by one (the sweepable amount is not carried); the restore
  refuses it by `house operations`. The second gives a completion's gas twice the `used` and half
  the `effective_price`, the same product and fee and within the bounds; the restore refuses it by
  `receipt gas`. `indices` and `sender_nonces` need no such plant: the decoder recomputes both
  from the object, so a consistent wrong value needs a wrong address or record, which an older
  part refuses. Red: row 37a's refusal comes first, with another text.
- `an_old_form_snapshot_that_restores_today_still_restores` (review round 2): through
  `restored_then` (the running writer's own state, encoded, decoded and restored, with no
  snapshot record in the database), the snapshot of `record_lines_mainnet.json` after record 44 (old form until B; an Ethereum network,
  so the scan derives `indices`; a consumed house nonce, so it derives `sender_nonces`) restores,
  and restore-then-replay equals full replay. It passes today and after every merge, so it is
  committed with (b) at the start of A2. Wrong build of A2's code: compare the five parts for an
  old-form object too; the scan's `indices` entry then differs from the object's none, and the
  restore refuses.

Merge B (keeping the dropped values, the encoder, the required keys and the lift):
- `a_resolution_at_its_bound_snapshots_with_its_receipt_gas` (review round 1): the writer's
  snapshot of `record_lines_mainnet.json` after record 44, decoded, holds on that resolution the
  `gas` of record 44's body. Red: no `gas` is encoded. Wrong build against the finished code:
  keep resolution gas only below the bound (`ledgers.rs:4662-4667` as today); the encoder then has
  no gas for record 44, and the test's comparison sees it.
- `a_failure_snapshots_with_each_spenders_gas`: the `_rehearsal_house` cut's failure, encoded by
  the writer, holds each spender's gas as the record does. Red: no spender gas is encoded. Wrong
  build: keep failure gas as a set (`ledgers.rs:86`).
- `house_operations_survive_restart_and_snapshot` (plan 1zr S5's test; the flip of
  `a_journal_holding_receipt_gas_starts_slow_and_a_refused_snapshot_never_stops_the_writer`): the
  writer snapshots `pilot_eth_forward()`, a restart restores from it (`restored_from()` is the
  snapshot), and head and watch equal the replayed writer's. Red: the hold.
- `a_snapshot_with_a_wrong_sweepable_or_nonce_is_refused` (plan 1zr S5's test). The sweepable
  amount is not carried, so the plant changes what gives it: a sweep's `amount` one higher, and
  separately a `sender_nonces` value one higher, each re-encoded with a fresh digest. The restore
  refuses each by part name. Red: the hold refuses first, with another reason.
- `a_restore_at_every_cut_of_the_house_journeys_equals_full_replay`: for every cut from the first
  house operation to the end of `mainnet_usdt`, `rehearsal_sepolia` and `rehearsal_deposit_day`,
  restore at the cut and replay the rest (`restored_then`, `sweeps.rs:3331-3356`). The encoded
  state must equal full replay's. Red: the hold.
- `the_house_snapshot_fixtures_are_the_writers_bytes` (row 54), and the regenerated mainnet cuts
  in `check_published_cuts`. Red: the writer writes plan 1zs's form.
- `a_restored_writer_answers_a_repeated_house_request_with_its_record` (row 41) and
  `a_restored_writer_refuses_a_consumed_seat_nonce`. Red: the hold.
- `a_reopened_failed_execution_restores_its_state`: restore between the failed execution and its
  reopening, then replay the reopening. The state returned and the nonce re-reserved equal full
  replay's. Red: the hold.
- `a_pilot_map_without_plan_1zrs_keys_is_refused`, in the decoder and both oracles (rows 51 and
  52). Red: today the form is taken.
- `a_journal_naming_a_new_form_snapshot_restores_from_it` (review round 3; the flip of (b)'s
  `a_journal_naming_a_new_form_snapshot_cannot_start_before_merge_b`). Same database and store.
  `Writer::start` restores from the object (`restored_from()` covers record 29). The tail replay
  regenerates the snapshot record with B's encoder, whose bytes row 53 holds equal to
  `_mainnet_early_zr`, so the digests match. Head and watch equal a replayed writer's. This is
  the only journal in which a new-form object's digest is one the running release reproduces, and
  it exists only from B. Red: the replay error.
- The flips (row 55), each renamed for what it now asserts:
  `a_house_operation_snapshot_waits_for_the_pilot_map` becomes
  `a_house_operation_snapshot_is_written_and_restored`; `a_snapshot_waits_for_s5_after_a_failed_execution`
  becomes `a_snapshot_after_a_failed_execution_is_written_and_restored`;
  `a_restore_rebuilds_the_seat_balance_a_sweep_cancel_needs` keeps its name and takes the
  snapshot it expected refused (`sweeps.rs:2174`); `a_restore_refuses_a_journal_the_writer_would_not_snapshot`
  becomes `a_restore_takes_the_house_journal_the_writer_snapshots`;
  `a_snapshot_record_over_a_hold_fails_replay_by_name` becomes
  `a_snapshot_record_over_a_house_operation_replays_to_its_digest`;
  `a_resolution_at_its_bound_restores_as_full_replay_and_one_below_is_held` becomes
  `a_resolution_at_and_below_its_bound_restores_as_full_replay`. Each is a hold marker whose name
  says it waits for S5, and plan 1zr section 9 gives part 3 the lift, so the plan directs each
  flip. No other test asserts a hold (`rtk proxy grep -rn "its pilot map\|until S5" crates`).
  None flips before B: in A1 and A2 nothing that snapshots today stops snapshotting, and
  `a_resolution_at_its_bound_restores_as_full_replay_and_one_below_is_held` (`sweeps.rs:3359`)
  stays green unchanged through both, because the gas kept at the bound (row 39) is in B.

(b) Characterisation tests, which pass on today's code and after every merge (one, marked, until
B). They are committed in their own commit at the start of the merge named, before its failing
tests. Each wrong build below is a
mutation of the finished code (after B), not of today's, and the builder records that it turns
the test red (review round 1: a wrong build that is today's code cannot be both):
- `a_mainnet_journal_restores_at_every_cut_as_full_replay`, over `record_lines_mainnet.json`. It
  has no house operation, a Bitcoin completion with null gas (record 33) and an Ethereum
  resolution at its bound (record 44), so neither hold applies today, and every cut snapshots and
  restores. It compares the encoded state of restore-then-replay with full replay's, through the
  decoder (`restored_then`). After B that encoding holds each receipt's `gas`, so the comparison
  observes it. Wrong builds of the finished code: `fill_from` does not take `receipt_gas` from
  the scan (`history.rs:579`), so the restored writer encodes no gas for record 44 and differs at
  every cut after it; the encoder writes a gas map for a Bitcoin receipt, which the decoder in
  `restored_then` refuses at every cut after record 33.
- `a_journal_naming_a_new_form_snapshot_cannot_start_before_merge_b` (review round 3). The
  database holds `record_lines_mainnet.json` through record 29, then a snapshot record that covers
  record 29 and names the digest of `_mainnet_early_zr`, and the store holds that object.
  `Writer::start` fails with a replay error (`WriterError::is_replay`) at the snapshot record's
  position. Its detail is `same`'s "the journal holds … but the writer writes …"
  (`replay.rs:201-229`). The journal's row count is unchanged. It holds today (the decode refuses
  the object), in A1 (row 37a passes it over) and in A2 (it would restore, but the tail replay
  meets the record). In each case replay regenerates the record with the old-form encoder
  (`replay.rs:850-869`), and the digest differs. It is committed as (b) at the start of A1. Wrong
  build of A1 or A2: replay that takes a snapshot record without comparing it (`same` skipped
  for `Body::Snapshot`); the start then succeeds. In B it flips (below).
- The test journals' bytes: the existing comparisons of `snapshot_encoding_4.hex` and the four
  encoding-5 fixtures, and `check/upgrade_rehearsal.py` from 2c55531e. Wrong builds of the
  finished code: `gas: null` appended in a test journal; a `pilot` map written for a test journal.

Wrong builds for (a), each turning at least one named test red: omit `sender_nonces` (plan 1zr's);
restore executions as live after their reopening (plan 1zr's); encode house operations into
`custody.withdrawals` with client id 0 (today's `withdrawals_value`); leave `house_client_ids` out
of `fill_from`; keep resolution gas only below the bound; keep failure gas as a set; reserve nonces
by network; count a sweep's amount in O; let `fill_from` take the scan's executions without
comparing them; count `indices` from 0.

#### 3.5 The cut: two code merges, the first in two parts (review round 1)

The rule from part 2b: no merge may let a journal replay that cannot snapshot. Part 3 never
widens what replays. A journal holding a house operation or receipt gas already replays (plan 1zr
S3 and S4) and is held from snapshot. That is allowed only because no pilot-rules journal can
launch, and a held snapshot leaves the writer running (`tests/writer.rs:11546`). Two more rules
come from review round 1. Nothing that snapshots today may stop snapshotting before the lift. So
no value dropped today is kept before B: keeping a resolution's gas at its bound would make
`holds_receipt_gas` (`ledgers.rs:5017-5019`) hold a journal that `sweeps.rs:3359` snapshots and
restores today. And the Python checker and the Rust decoder must agree on main after every merge,
so no fixture lands without the Rust reader that takes it.

- **A, the readers and the scan; the holds stand.** It is over budget as one merge (about 2,400
  lines), so it lands in two parts:
  - **A1, both readers (36 rows, about 1,500 lines; generated: the appended vectors and the
    three fixtures, about 2,800 lines).** Both oracles and the Rust decoder take the four keys and
    the gas together, all or none, with every check of 3.2. The fixtures and journeys land with
    them. The writer still writes plan 1zs's form, and all three readers still take it. The
    restore passes over a new-form object (row 37a).
  - **Why A1 passes over instead of validating (review round 2).** Moving A2's validation into A1
    would put about 2,400 hand-written lines (A1's 1,500 and A2's 900) in one merge, past the
    budget. Passing over costs about 15 lines and one test, and A2 flips it.
  - **A2, the restore scan (8 rows, about 900 lines).** The scan books every plan 1zr record and
    compares each new part. The object reader reads house operations, executions and receipt gas.
    `AUTHORIZATION_TIMES_LATER` goes. Both holds still stand, and no value is kept that is dropped
    today.
  - **Why not by value family (the coordinator's split).** Python is never split from Rust. A
    split by family (house operations and executions; nonces and gas) does not fit the code. The
    four keys and the gas are one all-or-none group (`check/snapshot_encoding_4.md:137`;
    `snapshot_encoding_4.py:869`), so every fixture carries all of them. And a house operation's
    journey cannot be booked without its gas records: in `mainnet_usdt` the first sweep, record
    19, completes with gas at record 25. A family split would leave half of each merge's checks
    without a whole fixture or journey to prove them. Readers then scan is the split where each
    part is proven by the full fixtures and journeys.
- **B, keeping the dropped values, the encoder, the required keys and the lift (16 rows, about
  1,150 lines; generated: the three mainnet fixtures' diffs).** Rows 38, 39, 36b and 41b keep
  the spenders' gas and a resolution's gas at its bound. The encoder writes the four keys and the
  gas. The three readers require them. The holds go, the hold markers flip, and the published
  mainnet fixtures are regenerated.

After each merge, CI is green and no journal is stranded:
- **After A1.** The writer and every old-form restore behave as before. The only new restore
  behaviour is row 37a: a new-form object, which only the Python fixtures make, is passed over, so
  nothing unvalidated is taken (review round 2). The oracles and the Rust decoder agree on every
  fixture byte. The appended vectors replay through the Rust tests that read
  `record_lines_pilot_eth.json` (part 2b's list), and none may be edited to pass. Every journal
  that snapshots or restores today still does.
- **After A2.** An old-form object that restores today still restores: the five new parts are not
  compared for it (3.2), as `an_old_form_snapshot_that_restores_today_still_restores` shows. A
  journal that snapshots today is booked by the scan as before: it holds no plan 1zr record that
  `book_receipt` refused, since any such record was held by the writer. The scan keeps gas by the
  writer's rule, so `snapshot_hold` judges the same state as the writer. A new-form object is
  compared on every part. The oracles and the decoder are unchanged from A1, so they still agree.
- **After B.** Every journal snapshots and restores in the new form, which the writer, the decoder
  and both oracles all require. The old form is refused, and no stored object has it (row s5).
  The characterisation tests run on the writer's own snapshots, so they hold the new form and
  stay green.

Commits in each merge: the failing tests, then the code; in A2 the characterisation commit (b)
comes first. The line budget counts hand-written code and tests. A reviewer checks generated
vectors and fixtures by regenerating them (`--write-pilot-eth`; the line checker's replay
comparison), not by reading them (open question 3, accepted).

**Rollback, exactly (review round 1).** Three cases:
- **A test journal**, the pilot's own included: no `pilot` map and no `gas`, so its objects are
  the same bytes under every merge, and any release reads them. `check/upgrade_rehearsal.py`
  proves this from 2c55531e.
- **A pilot-rules journal holding a snapshot record of a B object, started by an older release
  (review round 3, read from the code).** A store object is tried only for a snapshot record that
  names its digest (`snapshot.rs:271-316`, the object checked against the named digest at `snapshot.rs:472` and `487`, then restored at `387` and `392`). So every B object comes with a B snapshot record, and
  an older release meets that record whichever way it goes:
  - Its restore function refuses the object, and `snapshot::restore` passes it over and tries an
    older snapshot, or none. Under A2 it refuses a house object by the hold after `fill_from`
    (`restore4.rs:151-154`), and one with a resolution at its bound by the `receipt gas` part.
    Under A1 row 37a refuses it, and before A1 the decoder refuses it ("pilot: keys"). Either way
    the start replays from before the record.
  - Or, under A2, it takes a new-form object that holds nothing A2 refuses, and the tail after the
    object still begins with the record.
  - Replay regenerates each snapshot record with the running release's encoder and compares it
    (`replay.rs:850-869`, `same` at `replay.rs:201-229`). The older encoder writes plan 1zs's
    form, so the digest differs. For a house journal under A2 it stops earlier: `encode_4`
    refuses by the hold (`snapshot.rs:44-50`), and the refusal becomes a replay error at the
    record (`replay.rs:178-183`).
  - So the start fails with a replay error (`WriterError::is_replay`) at the snapshot record's
    position, and nothing is appended. It is not a successful replay.
    `a_journal_naming_a_new_form_snapshot_cannot_start_before_merge_b` proves it.
  The reverse also holds: B cannot replay an old-form snapshot record of a pilot-rules journal
  that an older release wrote. Parts 1 and 2a changed the `pilot` map the same way. It strands
  nothing, because no pilot-rules journal exists: every release refuses its launch (row s5,
  `the_writer_launches_no_pilot_rules_journal`), and neither vector file holds a snapshot record
  (`grep -c '\"kind\":\"snapshot\"' crates/fbx-journal/tests/record_lines_mainnet.json crates/fbx-journal/tests/record_lines_pilot_eth.json`
  gives 0 and 0). Once S6 lets one launch, the rollback floor for a pilot-rules journal is B, and
  S6 must state it.

#### 3.6 Known problems from part 2b-i

Each of these is read from the code on c2555e18:
- `canonical_address(rail, address)` stays and calls `canonical_address_with_tokens(rail,
  address, &[])` (`crates/fbx-journal/src/custody.rs:1001-1003`), and `bitcoin_script_address(script)`
  calls `bitcoin_script_address_on(script, "bitcoin")` (`transaction.rs:348-350`). Part 2b's rows 1
  and 2 asked for the new signatures in place of the old. **Part 2b-ii settles it**: it moves
  every caller to the network and token forms and removes both two-argument functions. Its
  allowlist lint would fail on the `"bitcoin"` literal at `transaction.rs:349` anyway. Part 3 adds
  no call to either old form: its new address checks (a house operation's `address`, a sender's
  address) use the token form with the snapshot's token set.
- The decoder's address checks still refuse only Tether's mainnet contract: `encoding4.rs:2483`,
  `2509`, `2572` and `2683` call the two-argument `canonical_address`. That is part 2b's row 31,
  assigned to 2b-ii, and **2b-ii settles it**. Part 3 depends on it, because 3.2 refuses a token
  as a house operation's `address`; an A1 plant covers that case in the oracles and the decoder.
- A 132-character `0x` string is canonical base64 (`python3 -I -c "import base64; s='0x'+'ab'*65;
  base64.b64decode(s, validate=True)"` exits 0). So the writer's `inventory_proof`
  (`ledgers.rs:1494-1502`) and the line checker's wallet proof (`journal_lines.py:223`) take
  Ethereum-form evidence for a Bitcoin wallet. Part 2b's lessons already ask for "0x evidence on
  W1" to be refused, so **2b-ii settles it**: Bitcoin evidence must decode to a BIP-322 simple
  signature, a consensus-encoded witness stack that uses every byte (`bitcoin::consensus::deserialize::<Witness>`
  in Rust, a compact-size parse in the checker), not just any base64. The snapshot carries no
  evidence (the `owner_wallets` map has none, `check/snapshot_encoding_4.md:103`), so part 3 has
  nothing to add.

#### 3.7 Open questions for the overseer (all five recommendations accepted, review round 1)

1. Should `executions` carry `untouched`, as `resolutions` do? Recommendation: yes. The writer
   keeps the touch count (`Execution.touched`, `ledgers.rs:396`), and plan 1zr's slice 14 says a
   reopening returns the old state only when no later record named the operation. The Rust
   restore takes it from the scan anyway. Carrying it lets the Python checker compare it and
   puts it under the digest. It costs one bool and changes only the made-up pilot-eth fixture.
2. Resolution `gas` null on a Bitcoin rail (3.1): is this a fix of S0's text, not a new rule?
   Recommendation: yes. The writer already refuses gas there (`ledgers.rs:4602-4604`), and
   plan 1zr's open question 5 keeps Bitcoin resolutions in record format 2's form.
3. Count generated vectors and fixtures outside the 1,500-line budget? Recommendation: yes. Count
   them separately, and have the reviewer regenerate them. Otherwise A1 must split into two
   merges, one per fixture, and each would need the line checker change.
4. Restore at every cut of the three house journeys, or at chosen cuts? Recommendation: every
   cut, about 150 restores. The builder measures the test's time in its first CI run and reports
   it. A sample would miss a value that is right only at some positions.
5. The Anvil append in `rehearsal_deposit_day` (3.4): keep it in part 3? Recommendation: yes.
   It is the only vector where a third Ethereum network name reaches `indices` and
   `sender_nonces`, and it adds about ten records.

#### 3.8 Contradictions found while planning

- Plan 1zr section 5 lists `indices` and `sender_nonces` as state. The writer keeps neither; it
  derives both (plan 1zr's S2 build choices; `ledgers.rs:2394-2420`, `4257-4300`). Part 3 carries
  them as checked copies, never as the restore's source.
- `AUTHORIZATION_TIMES_LATER` guards nothing since part 1. Part 1 removed the holds it described
  (`holds_expiry_clock`, `authorization_ages_known`), and the constant is now only words in
  `pilot_launch_refusal` (`writer.rs:331-333`), whose launch stays refused by `PILOT_LAUNCH_LATER`.
  Lifting it changes the message and one test (row 44), nothing else.
- S0's schema needs three values the writer drops: spender gas (`ledgers.rs:86`), resolution gas at
  the bound (`ledgers.rs:4662-4667`), and the house client ids after a restore (`history.rs:570-584`).
  Rows 38, 39 and 41 keep them.
- Plan 1zr check 5 reserves nonces per sender, but the snapshot readers reserve per network
  (`encoding4.rs:2735`; `snapshot_encoding_4.py:996-998`). Rows 6, 13 and 31 fix it.
- Plan 1zr's S5 test `a_snapshot_with_a_wrong_sweepable_or_nonce_is_refused` names a sweepable
  amount, but no snapshot value carries it. 3.4 plants the value that gives it.

**Review round 1 (Codex, 2026-12-19: REWORK).** Each finding is fixed:
- P1: B keeps a resolution's gas at its bound and the spenders' gas (rows 38, 39, 36b, 41b moved
  from the read merge to B). Before B nothing that snapshots today is held, and `sweeps.rs:3359`
  stays green unchanged (3.4, 3.5).
- P2, rollback: 3.5 states each case exactly. A release before the lift refuses a lifted house
  object by the hold after `fill_from` (`restore4.rs:151-154`) and replays.
  `a_house_object_is_refused_by_the_hold_while_it_stands` tests that at the restore function
  (renamed in review round 3).
- P2, readers disagreeing: the Rust decoder lands in A1 with the oracles and the fixtures.
- P2, scan cost: 3.2 now claims only the scan's existing bound. A test over a long custody
  history (1,100 sweep cycles) proves it.
- P2, characterisation: the wrong builds are mutations of the finished code. The at-bound gas
  is observed by the new B test `a_resolution_at_its_bound_snapshots_with_its_receipt_gas`.
- The cut follows the coordinator's two code merges. The first is split readers then scan, not
  by value family, for the reason in 3.5.

**Review round 2 (Codex, 2026-12-19: REWORK).** Each finding is checked against the code and
fixed:
- P1, old-form snapshots under A2: 3.2 now has a rule for the two forms. The form is told only
  by plan 1zr's group, all or none (row 26; `snapshot_encoding_4.py:869`). An old-form object
  gets the five new parts from the scan. Every value it does hold is compared. A new-form object
  is compared on every part. `an_old_form_snapshot_that_restores_today_still_restores` and
  `a_new_form_object_with_one_wrong_value_is_refused` (A2) prove both. The old-form branch goes
  in B (row 42b), with the decoder's refusal of the old form.
- P2, A1 taking objects it cannot check: A1's restore passes over any new-form object (row 37a;
  `state4.rs:476` reads plan 1zs's keys only and `history.rs:655` compares no plan 1zr part
  today). `a_new_form_object_is_passed_over_until_its_restore_checks` (A1) tests it, and A2 flips
  it into `a_new_form_object_without_house_operations_restores`. That needs a new-form object
  that A2 can take, so A1 adds `_mainnet_early_zr` (row 20): record 29, before any receipt and
  any house operation. Moving A2's validation into A1 is not smaller: about 2,400 lines in one
  merge.

**Review round 3 (Codex, 2026-12-19: one P1).** The pass-over tests could not pass at
`Writer::start`: a store object is tried only through a snapshot record naming its digest
(`snapshot.rs:271-316`, the object checked against the named digest at `snapshot.rs:472` and `487`, then restored at `387` and `392`), and replay regenerates that record with the running encoder
(`replay.rs:850-869`). So an A1 or A2 release fails a journal that names a new-form object, with a
replay error at the record, and nothing is appended (3.5). The tests changed:
- `a_new_form_object_is_passed_over_until_its_restore_checks` (A1),
  `a_new_form_object_without_house_operations_restores` (A2),
  `a_new_form_object_with_one_wrong_value_is_refused` (A2) and
  `an_old_form_snapshot_that_restores_today_still_restores` now run at the restore function, over
  a database with no snapshot record.
- `a_house_object_is_passed_over_while_the_hold_stands_and_the_writer_replays` is renamed
  `a_house_object_is_refused_by_the_hold_while_it_stands`, at the restore function. Its
  `Writer::start` half is dropped: the existing `a_snapshot_record_over_a_hold_fails_replay_by_name`
  (`sweeps.rs:2448`) already covers a start over such a record.
- New `a_journal_naming_a_new_form_snapshot_cannot_start_before_merge_b` ((b), from A1) states the
  start-level truth, and B flips it into `a_journal_naming_a_new_form_snapshot_restores_from_it`.
  That B test is the one journal where a new-form object's digest is reproduced by the running
  release. Before B no such journal exists.
- Every other test was checked for the same flaw: a snapshot record written by a later merge's
  encoder, replayed by an earlier merge. The B tests (`house_operations_survive_restart_and_snapshot`,
  the flips, `a_journal_naming_a_new_form_snapshot_restores_from_it`) write and replay their
  records with B's encoder. The cut tests (`a_restore_at_every_cut_of_the_house_journeys_equals_full_replay`,
  `a_mainnet_journal_restores_at_every_cut_as_full_replay`, the scan-cost test) use `restored_then`
  or `restore4::restore`, with no snapshot record. None other has the flaw.

The cut table is unchanged: same 60 rows, same merges.

**Not in part 3.** The launch refusal (`PILOT_LAUNCH_LATER`, plan 1zr S6), the internal API's
routes (S6), the staging rehearsal (plan 1zr R) and every 2b-ii item in 3.6.

**A1 as built (2026-12-19).** Merge A2 and B are planned against what merge A1 holds, which
differs from the text above in these places:
1. The appended `rehearsal_sepolia` journey ends with a `house_funded` that returns the ETH house
   to 997,870,000,000,000,000 wei, so the balance that
   `the_writer_books_plan_1zr_records_in_mainnet_and_rehearsal_journals` (`ledgers.rs:7125`) pins
   for the whole journal stays as it is.
2. Two selftest plants that append to `rehearsal_sepolia`'s end ("a credit after a sweep gave no
   room back", "a credit up to deposit_day after a sweep") first cut the journal back with
   `end_with("sweep 1 completed balance")`; their planted journals are byte for byte the ones
   before A1.
3. The made-up `snapshot_encoding_4_pilot_eth` fixture is rewritten, not only given `untouched`:
   3.2's rules refused its ids above the position, its house operations without authorizations,
   its house gas outside conservation and its execution naming another txid. Its bytes are read
   only by the encoding-4 selftest, the decoder's fixture test and a zstd round trip
   (`snapshot.rs:702`) that holds for any bytes.
4. The reopened and re-included failed execution is sweep 4's (records 84 to 93), not sweep 2's:
   a completed operation cannot be re-included. `_rehearsal_house` is record 91.
5. The nonce control is `rehearsal_sepolia` at record 45 (seat A's sweep and the house's
   withdrawal each live at nonce 1), the fixture `snapshot_encoding_4_nonce_control`, written by
   `journal_lines_selftest.py --write-snapshots` and read by both oracles' selftests and by
   `a_nonce_is_reserved_per_sender_so_a_seat_and_the_house_may_hold_the_same_one`. Before A1 the
   oracle refuses it by "authorizations: unknown withdrawal", not by the reservation text.
6. The Rust decoder takes no `ambiguous` state, so the control "a Bitcoin ambiguous resolution
   with a null gas" runs in the two oracles only.
7. The plant "a house operation whose address is the rail's token" asserts the shared prefix
   "mainnet address", since the decoder's text goes on "invalid address".
8. Row 29's checks (house-operation ids below the position, client ids unique) sit in the
   house-operation check called from the `pilot` checks, so the decoder refuses in the oracle's
   order.
Also: the oracle's dump for the Rust tests carries the plan 1zr plants only, since row 37a
refuses every new-form object in `every_valid_oracle_state_restores_to_a_book_that_gives_it_back`;
and the seeded append fuzz's pinned counts in `crates/fbx-io/tests/db.rs` are 6,169 and 4,261
over the appended journeys.

**Work bounds (A1 review rounds 1 to 3).** The decoder indexes, once each, in O(n log n) with
`BTreeMap`s (n the entries): a new-form object's failed executions and send authorizations by
operation, and each operation's prepared attempts by number (the first of a number, as the old
search from the front found it), completions by attempt and occurrence, live paid-twice attempts,
and live completions and resolutions per attempt; a failure's proof is checked against a set of
the operation's sends. The checks are shared by withdrawals and house operations, so a long retry
history on one sweep is checked in linear time. Tests count the reads through a reader that exists
only in the tests (every start and encode uses `Unread`, which notes nothing): 180,008 reads for
20,001 executions beside 20,006 operations (1,200,460,020 before), and for one sweep with 20,000
bumps, 20,000 broadcasts of its last, a resolution of each and a failure naming each, 160,078
reads for its 80,000 entries (1,200,100,050 before). Actor enrolment stays as it is: `enrolled` holds at most
four seats, which the decoder enforces, so it is at most four comparisons per actor.

These nested loops remain on the decode path, as on main, and no list A1 added reaches them; they
are for a follow-up:
- `accounts_consistent`: each `custody.debt` entry finds its engine account by a linear search,
  O(debt entries x engine accounts); debt has at most one entry per account and user asset.
- `collect_authorizations`: each user withdrawal's cancel looks for its house address among
  `custody.house_addresses`, O(user cancels x house addresses); an Ethereum network has one house
  address, and each Bitcoin one is a `house_address` record both operators sign.
- `authorization_history`: each Bitcoin withdrawal's attempt is checked to conflict with every
  earlier attempt, O(attempts^2 x outpoints) per withdrawal, Bitcoin only (house operations are
  Ethereum); the rule is pairwise.
- `failures_consistent` on a test journal (no `pilot` map): each failure's proof is compared with
  the withdrawal's sends, O(failures x sends) per withdrawal.
No code caps an operation's attempts: each is a lease holder's `attempt_authorized` that the owner
signs on a device (part A), and R2 allows only a cancel once an attempt expires.

**A2 as built (2026-12-20).** Merge B is planned against what merge A2 holds, which differs from
the text above in these places:
1. The restore compares `house operations` and `executions` right after `withdrawals`, before
   `authorizations`, and `indices`, `sender nonces` and `receipt gas` after `launch hash`. The
   decoder requires a sweep's send to be authorized for the sweep's amount, so the consistent
   plant of `a_new_form_object_with_one_wrong_value_is_refused` raises both, and the restore names
   `house operations` first.
2. The carried `indices` and `sender_nonces` wait on the restored ledgers (`Ledgers::carried`)
   until `fill_from` takes them; its presence is the form read. The writer's own state never
   holds them.
3. Receipt gas is read by one reader of an operation's completions, paid-twice records and
   resolutions (`restore_receipt_gas`) beside `outcomes_of` and `resolutions_of`, which keep
   their signatures.
4. A failed execution read from an object gets its operation's touch count when `untouched`, and
   another count when not, as `resolutions_of` does.
5. `an_old_form_snapshot_that_restores_today_still_restores` cuts after record 44's transaction
   (record 46): a cut at record 44 ends inside it, and replay refuses it.
6. The scan-cost journal has one credit, the vectors' 20 USDT to seat 1, swept one unit per
   cycle, each top-up paying its sweep's gas (21,000 gas at 1 wei), so neither the sweepable
   amount nor the cap needs a credit per cycle. Plan 1zs's form cannot carry a house operation, so
   its object is the writer's state without its house operations, and the restore stops at its
   first comparison after the scan ("authorization {id}/1 has no time"), not at the hold. The
   counting session runs with sequential scans off, so the rows counted are the rows the
   statements fetch. The restore's three reads outside the scan (the newest `format_upgrade`,
   the oldest `launch`, the record at the cut) are counted on their own in the same database and
   taken off. The statements equal the pages plus those 3, exactly. The rows the database reads
   for the scan are not exact: its planner walks the `seq` index (the primary key or
   `journal_recovery_seq`) for some kinds and reads entries of other kinds, 106 rows for 24
   custody records in one hosted run. Both indexes serve `ORDER BY seq`, so the plan cannot be
   pinned without dropping them. The exact measure is the page count (overseer, review round 1
   of A2). The rows are held to not growing with the records of other kinds: the same 10 cycles
   with and without 400 clock samples before each (4,000 in all) read 214 rows each for 132
   custody records on server 2, and the test bounds both at 4 rows per custody record. A page
   query that cannot use the kind index (`kind || '' = $1`) reads 6,519 and 170,519.
7. Found for merge B: `rebuild_sums` (`state4.rs`) still counts every operation's amount in O and
   no failed execution's fee. Only an object holding a house operation or an execution meets
   it, and the hold refuses every such restore in A2. B must count a house operation's gas and
   never its amount, and each live execution's fee, as the writer does; the cut tests of 3.4
   observe it.
8. `a_mainnet_journal_restores_at_every_cut_as_full_replay` is not built in A2: no merge is named
   for it and its wrong builds are B's.

**B as built (2026-12-20).** Merge B differs from the text above in these places:
1. Two rules of A1's readers were wrong for states the writer now writes, and B corrects them in the
   decoder and both oracles. A house operation's id may equal the snapshot's position: a
   `sweep_requested` or `top_up_requested` moves no money, so its record can end a transaction (a
   withdrawal's request cannot, its balances follow it). And the writer's `live` flag on an
   authorization now applies the readers' rule that a live failed execution kills every attempt at
   its nonce (`authorizations_value`).
2. The rehearsal fixture (`snapshot_encoding_4_rehearsal_state.json`, `rehearsal_deposit_day` at
   record 40) is regenerated too, from the line checker's replay; row 53 did not name it. The mainnet
   records 29 and 48 are the line checker's replay; the new `snapshot_encoding_4_mainnet_early.hex`
   must equal A1's `_mainnet_early_zr.hex`, which `journal_lines_selftest.py` checks and the writer
   of `--write-snapshots` never rewrites. The edge fixture is hand-made, as since spec 1m: its four
   keys come from the line checker's replay at its record 56 with its own house address as sender,
   and each Ethereum outcome takes the gas of the replay's same outcome (occurrence 1's for its
   made-up occurrence 2).
3. `fill_from` compares plan 1zr's parts for every pilot-rules state, deriving `indices` and
   `sender_nonces` when the state carries none (the writer's own ledgers), and adds a `spender gas`
   part. A pilot map without plan 1zr's group is refused at read (`restore_pilot`), as at decode.
   From B a completion's gas is part of its operation's value, so a gas plant is refused by the
   operation's part (`house operations`) before `receipt gas`; A2's two tests say so.
4. Row 54's house fixtures are checked by `the_house_snapshot_fixtures_are_the_writers_bytes`, not
   inside `check_published_cuts`. `a_reopened_failed_execution_restores_its_state` is not a test of
   its own: the every-cut test restores between sweep 4's failed execution and its reopening in
   `rehearsal_sepolia` and compares the whole state. `a_restored_writer_answers_a_repeated_house_request_with_its_record`
   is `a_restored_writer_refuses_a_repeated_house_client_id`: the request call that answers is S6's.
   `a_snapshot_with_a_wrong_sweepable_or_nonce_is_refused` is not built: it passes on A2's code,
   where the decoder refuses the nonce plant (it recomputes `sender_nonces`) and A2's
   `a_new_form_object_with_one_wrong_value_is_refused` the amount plant, so it would test nothing B
   changes. Row 41's wrong build is in item 8.
5. The every-cut test passes over a cut strictly between a `reconciliation` and the earlier cut it
   names (records 68 to 89 of `mainnet_usdt`, 64 to 95 of `rehearsal_sepolia`): the writer refuses a
   reconciliation whose cut is before its newest snapshot, so no journal holds a snapshot there.
6. `an_old_form_snapshot_that_restores_today_still_restores` keeps its name and loses its assertion
   that the writer writes plan 1zs's form; it still restores the writer's snapshot after record 44's
   transaction. The A2 scan-cost test is unchanged: its object, the writer's state without its house
   operations, still stops the restore at its first comparison after the scan.
7. Work bounds: the new encoder and reader paths take each outcome's and spender's gas by one
   `BTreeMap` lookup and walk each list once. Review round 1 found one path that did not:
   deriving `sender_nonces` (the encoder's, and both sides of the restore's comparison) found
   each failure spender's attempt by scanning the operation's attempts, n² for n spenders. It now
   indexes the attempts by txid once per operation, the lowest-numbered attempt winning as the
   scan did, and reports its reads to the test-only `Reads` counter:
   `deriving_sender_nonces_reads_each_attempt_and_spender_once` pins exactly 2n reads at 1,000 and
   2,000 sends, and `a_spender_names_the_first_attempt_with_its_txid` pins the duplicate rule.
8. `house_client_ids` in `fill_from` is not redundant: the object gives each client id a
   placeholder position (`restore_house_operations`), and `fill_from` takes the records'
   positions from the scan, which full replay holds and S6's answer to a repeated request needs.
   `a_restored_writer_holds_the_house_client_ids_replay_gives` turns red when `fill_from` stops
   taking them (row 41's wrong build).

**Size.** About three builder sessions, one per merge (A1 about 1.5 days, A2 about 1 day, B about
1 day).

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
| Signing an EIP-1559 transaction on a hardware wallet with no broadcast | Our own Ledger APDU code; Foundry's `cast mktx --ledger` / `--trezor` | **Per fbx-custody spec 6, decision 4:** the adapter builds and checks the bytes with its own codec, and the tool that drives the device is chosen by custody's H3 spike against that decision's requirement. `cast mktx`, which "builds and signs a transaction, without publishing it" ([Foundry](https://getfoundry.sh/cast/reference/cast-mktx)), is one candidate. **Not spiked** |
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
