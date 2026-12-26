# Plan 1zzh: Money v0, the owner's own money on a separate journal (an amendment to spec 1m)

Status: plan, draft 2, 2026-12-26. Class A (money, custody, journal). Slice S1 of the plan "Own
money on the pilot under caps" (version 2.1), which answers two Codex reviews (round 1 and round 2,
both SOUND WITH CHANGES), the device spike of 2026-12-24 and Codex review round 1 of this plan.
It amends spec 1m (the mainnet pilot)
and, through it, fbx-custody's spec 3 and plans 1zs and 1zp. Spec 1m gains a closing section that
points here, appended so no line this plan cites moves. Where this plan and spec 1m or plan 1zs differ for the money journal, this plan wins.
Every rule not named here stays as written. Nothing here is built. No record kind, key or format
changes in this plan: a mainnet journal's format is frozen before launch
(`specs/001c-record-format-2.md:74`, as plan 1zp section 17 reads it). Where a finding below
needs the format changed, it is gap G6 and a slice before launch. Decisions D4 and D5 are
taken; the owner still decides D1, D2, D3, D6, D7, D8 and D9.

Facts about code are read at fbx-exchange `origin/main` 57fe97f3 and fbx-custody `main` fd0ad79.
Line numbers are there. No cargo, test or tool was run for this plan.

Round 8 (2026-12-27) schedules the exchange work custody spec 6 (branch q/cs7) needs and this
plan omitted: the journal and address reads (G13, slice S1h), the operator binding check (G14,
slice S1i) and the rehearsal twin (V18.6, slice S1b part 3). It records the multi-nonce cancel
exception (V12.8), where the fee caps live (V15.4), the closing acknowledgement (V17.6, slice
S1j) and how slice S1c is cut. Its decisions are D10 to D13. Its custody facts are read at
fbx-custody main 3f6189a and q/cs7; its exchange facts at main 57fe97f3 and, where it says so,
q/s1b1 e45b85cb. Its review moved the acknowledgement check to W, took `xpub` on every Ethereum
rail (G14) and ruled that no journal on the money release reaches V12.8's case.

**Summary for the owner.**
- **What.** One journal holds real BTC and USDT for one account, yours. No one else can deposit,
  trade or be invited. The testers' pilot stays a test journal.
- **Simpler than spec 1m.** No sweeps and no gas top-ups. You fund the house address yourself.
  Your deposit stays at your deposit address. Withdrawals pay from the house address.
- **Only final money counts.** A deposit or payment counts only at Ethereum `finalized` or six
  Bitcoin confirmations. If a counted block ever disappears, the rail stops, and a person reverses
  the record by hand before anything resumes.
- **The device is not the check.** The spike showed the Trezor signs every tampered transaction.
  Our software compares the whole signed transaction with the plan before anything is broadcast.
- **Your decisions** are marked "owner decision". The caps and funding amounts are proposed, not
  confirmed.

## 1. What this plan replaces, by rule

The rules below (V1 to V21) replace or narrow these rules, for the money journal only. Test
journals and plan 1zr's rehearsal journals keep them. A rehearsal twin (V18.6) follows the money
journal's rules on a rehearsal rail set.

| Existing rule (file:line) | What it says today | Replaced or narrowed by |
| --- | --- | --- |
| 1m:28-29 | Funding needs gate 2: sweeps (spec 3b) built and tested | V4 |
| 1m:79-106, 1m:214-302, 1m:373-387, 1m:475-480, 1m:504-509, 1m:608-636 | The certification profile, its budget, rails, residuals, closing and table | V1 (the profile is not used: the code refuses its launch key) |
| 1m:205-211 | Phase 2 at US$500 and the US$300 lifetime budget | V15, V16, section 3 |
| 1m:212-213 | ETH house up to 0.01 ETH; top-up 1.5 times the sweep fee | V4, V16 |
| 1m:311-317 | An encrypted hot Bitcoin wallet, unlocked per call, passphrase in SSM | V9 |
| 1m:318-321 | An Ethereum seed in SSM | V9 |
| 1m:322-326 | USDT must reach the house before a withdrawal; no money before sweeps | V4, V5 |
| 1m:361-362 | "A bump reuses the nonce with a higher fee" | V12 |
| 1m:447 | Reorganisation: "Finality, then removals at any depth (spec 3)" | V6, V7 |
| 1m:453-463 | `age` backups of private descriptors and the seed; a restore drill that signs on a fresh instance | V9, V14 |
| 1m:484-488, 1m:491-502 | Closing: sweeps go on, sweep before withdrawing, remainders wait for spec 3e, then pause | V17 |
| 1m:560-561 (Done when 16), 1m:565-566 (19), 1m:599-601 (30), 1m:616-618 (33) | Sweep and top-up gates, the hot-wallet restore, closing with unswept USDT, the original rehearsal | section 5 |
| 1m:646 (gate 1 decision 1) | Sweeps approved at gate 2 before real money | V4 |
| 1m:674-675 (decision of 2026-12-04, item 4) | The bot may trade the owner's money | V2 |
| 1zs section 2.3 item 3 (`001zs:128-131`) | No copy of a signature outside the adapter and the journal | Kept; see D4 (option A), V19 |
| 1zs section 3.5 (`001zs:696-714`), 3.6 (`001zs:716-736`) | Phase 2 procedure; the US$300 lifetime budget | V16; phase 2 deferred (section 3) |
| spec 3:83-85 | Liquidity is per rail | V5 (per house address) |
| spec 3:98-100 | Blocks are watched until finality plus a day | V6 (for the journal's whole life) |
| spec 3:219-221 | The service reports removals automatically | V7 (by hand) |
| spec 3:230-233 | Past a rail's patience the service bumps | V12 (never automatic) |
| 1zp section 3.10 (`001zp:293-294`), 1zzd decision 12 (`001zzd:99-100`) | The verifier host runs in the backup region, in its own VPC | Deferred (section 3); the verifier runs on the node host |
| 1p section 6 steps 5 and 8 and the key-table rows 150-151 (`001p:150-151`, `:177`, `:180`) | A server-held wallet passphrase and seed in SSM, and `createwallet` with private descriptors | V9, V18 |
| 1p section 16 item 1 (`001p:370`) | The operator command line and launch commands are unbuilt | V18 (slice S1b) |

## 2. The rules

### V1. Scope: one journal, one account, mainnet rails only

1. The money journal is spec 1m's pilot journal (1m:31-60). It is a new format-2 journal whose
   rails are exactly `BTC/bitcoin`, `ETH/ethereum` and `USDT/ethereum`, the three in
   `MAINNET_RAILS` (`crates/fbx-journal/src/custody.rs:13`). `Custody::new` refuses a mix of mainnet
   and test rails (`custody.rs:529-536`), so it cannot be the testers' journal.
2. It is an ordinary mainnet journal, not the certification profile. Its `launch` carries no
   `certification_profile`: the code refuses that key today
   (`crates/fbx-journal/src/record.rs:669-674`). So 1m's profile rules (table in section 1) do not
   apply. V2, V15 and V16 take their place.
3. Its launch is the ceremony's manual-signer form (V9, V18): spec 1p section 6 steps 5 and 8 and
   the key-table rows for the private descriptors and the Ethereum seed (`001p:150-151`, `:177`,
   `:180`) are replaced. Today's launch-terms setting refuses a mainnet rail
   (`crates/fbx-api/src/launch_terms.rs:6-7`, `:124-128`), and the writer refuses every
   pilot-rules launch (`crates/fbx-server/src/writer.rs:314-328`, `:567-569`); V18's Money v0
   profile is the only way a mainnet rail may appear in launch terms. A `format_upgrade` naming
   a mainnet rail stays refused (`crates/fbx-journal/src/record.rs:740-748`).
4. It is disposable: it is never upgraded into, or reused as, a later money journal. Its archive
   is kept for seven years like any journal (1m:503).
5. It runs the same release as the testers' pilot, deployed by the same pipeline after the pilot
   ran that release. It has its own database, buckets, backup and credentials. It runs on the
   existing mainnet node instance. No spending key is on any server.
6. It has no public ingress. The owner reaches it through a Session Manager port-forward (spec 1p;
   1m:437).
7. Exactly one account is enrolled, the owner's, in one seat, by one `pilot_account_enrolled`
   (1m:73-78). The writer and replay refuse an order, an address, a credit and a withdrawal for any
   other account (1m:75-77; `check_address` calls `require_enrolled`,
   `crates/fbx-server/src/ledgers.rs:6596`; `request_check` does too, `ledgers.rs:3894`).
8. Order entry stays on. Nothing can fill: there is one account, and the engine refuses an order
   that would cross the same account's live order (`crates/fbx-core/src/engine.rs:728-733`). 1m's
   first-record `market_halt` (1m:96-100) is not used. V2 refuses everything that could add a
   second party.

### V2. The launch preflight refuses

The preflight (plan slice S2) runs before the first funding and before each later house funding.
It reads the fee caps from the custody settings file the money stack renders for the daemon
(V15.4, V16.3). It refuses, and makes no transfer, when any of these holds:

1. The faucet, certification liquidity or the certification key command is configured. (The
   server's own start already refuses them on a mainnet journal, 1m:61-64; the preflight checks
   the configuration too.)
2. The invite file is not empty (1m:87-89, adopted from the profile).
3. The quoting bot is configured, running or holds a key for the money journal. This replaces
   1m:674-675 (decision of 2026-12-04, item 4) for the money journal.
4. The journal holds a second `pilot_account_enrolled` (1m:85-87, adopted from the profile).
5. The narrowing `limits_changed` of V15 is not in force, or more than one narrowing exists.
6. The planned funding of V16, priced as 1m:202-204 prices holdings (BTC at the higher of the
   reference price and the last hour's high on two public sources; ETH at the higher of two; USDT
   at 1; a price older than 5 minutes or a missing source is no price), is over US$100 or cannot
   be priced.
7. The use gate (V3) has no recorded approval naming this journal's launch hash, or the
   journal's answer does not name the profile `"money_v0"` (G13; a rehearsal twin never does,
   V18.6).
8. Issues #518 and #521 are not closed by a merged change or a recorded owner decision (plan gate
   10; see V12).
9. Gate 13's 24 hours of clean reconciliation on the zero-funded journal are not in the journal.
10. The owner's go for that one transfer is not recorded (V3).
11. Either rehearsal has not passed: the dress rehearsal on both rails (section 5, row All) or the
    recovery rehearsal (V14; plan gate 12).
12. The verifier's verified run is missing, stale, future or behind the journal (1m:560-561;
    `001n:429-431`; `001o:43-47`).
13. Gap G11's writer one-payment-resource rule (slice S1f; V12.2) is not in force.

### V3. Use gate

The owner approves this amendment before the money journal holds money. The approval names the
launch hash and is kept with it, as 1m:103-106 asks of the profile. **Owner decision.** Each
transfer also needs the owner's own "go" (plan section 6). Neither approval is a go for any other
transfer. The preflight checks the approval (V2.7) and each transfer's go before that transfer
(V2.10).

### V4. No sweep and no gas top-up

1. No sweep and no gas top-up is authorized, prepared or broadcast on the money journal by
   exchange software, ever. The daemon offers neither. This replaces 1m:322-326, 1m:28-29 and
   gate 1 decision 1 (1m:646): no funding waits for spec 3b's sweeps.
2. The owner funds each house address (index 0 on Ethereum; the journaled `house_address` on
   Bitcoin) directly from his own wallet. The writer records a final transfer to a house address as
   `house_funded`, never as a deposit (`ledgers.rs:6723-6728`; spec 3:69-70). This holds for BTC,
   USDT and ETH gas.
3. The owner's deposit lands at his deposit address (index 1 on Ethereum) and is credited there
   under the caps (1m:165-192). It stays there for the journal's life.
4. The house address and the deposit address stay different. The writer refuses a deposit address
   the house holds (`ledgers.rs:6636`) and a house address an account holds (`ledgers.rs:6678`).
5. No other Ethereum index is used. The daemon refuses to derive or show one.
6. The ETH house holds at most 0.005 ETH (proposed, V16). This replaces 1m:212-213.

### V5. Withdrawals pay from the house, only with real house liquidity

1. A withdrawal pays from the house address. On Ethereum the writer already requires the signer
   to be the operation's sender, and a withdrawal's sender is the first house address
   (`ledgers.rs:4450-4461`, `:4510-4527`). On Bitcoin the change goes to the house (V10).
2. **Bitcoin inputs.** Every input of a Bitcoin attempt spends an output that pays the house
   address. The daemon builds the PSBT with these inputs named and no others. Every new payment
   spends every house output unspent at the finalized cut the plan is made at, with no coin
   selection, so a lost attempt shares an input with every later attempt (V14.7). The laptop client
   checks each input's previous output against the node's own view of that outpoint — its value
   and script — not the statement inside the PSBT, and requires the script to pay the house
   address it derived itself (V11.2). The writer cannot check this: it compares inputs with the
   authorized outpoints only (`ledgers.rs:4616-4625`, `:4657`), and an identity carries no output
   index (spec 3:103-109). See gaps G2 and G12.
3. **When an attempt may be authorized.** The daemon asks for `attempt_authorized` only while the
   house address itself holds the amount plus the attempt's maximum fee, read at the finalized cut
   (V6). On Ethereum the plan uses the house account's nonce at that finalized cut, never a
   pending or locally counted nonce (V14.7). A first attempt (kind `send`) is admitted only with a
   fee at or under `floor(0.8 × F)` in the rail's smallest unit: on Bitcoin `floor(0.8 × 5,000)` =
   4,000 sat of the 5,000 sat cap (1m:380-382), and on USDT `maxFeePerGas` at most
   `floor(0.8 × F)` wei per gas (a gas cost of at most `90,000 × floor(0.8 × F)` wei), so one
   replacement or cancel at the cap can meet the relay rules; a replacement (`bump` or `cancel`)
   may carry up to the cap. The daemon and the laptop client enforce this headroom (the daemon
   asks for no `send` and the laptop client refuses one, V11.3); they share the daemon's inputs
   (V11.6), so this is not an independent check. The writer enforces neither the cap nor the
   headroom: custody alone enforces both caps (V15.4). Today `attempt_authorized` carries no fee
   (`custody_kinds/pilot.rs:157-173`; gap G6). For USDT: the house holds `amount` USDT and the
   attempt's gas at its maximum fee plus one cancel's `21,000 × F`: `90,000 × floor(0.8 × F) +
   21,000 × F` wei for a send and `(90,000 + 21,000) × F` wei for a bump (gas units from 1m:262-266;
   F is V16's maximum fee per gas). For BTC: the house's spendable outputs cover `amount` plus the
   attempt's maximum fee, 4,000 sat for a send and 5,000 sat for a bump (the fee cap 1m:380-382
   states). A cancel needs only its own fee (1m:286-290). The reserve is per authorization: on
   Ethereum the withdrawal's gas and one cancel's, and nothing for closing; after closing, gas for
   the owner's own transfers is his own matter (he may send ETH to an address from any wallet). V20
   limits a rail to one live
   withdrawal.
4. The credited deposit is an asset of the journal. It never refills the house. Liquidity is per
   house address, not per rail. This narrows spec 3:83-85. A withdrawal that waits is shown as
   `waiting for liquidity`, and the agent is paged.
5. The account's checks stay: available balance, `day`, `exchange_day`, frozen and minimum
   (`ledgers.rs:3885-3938`). `net` bounds credits, not withdrawals (`ledgers.rs:6738-6741`).

### V6. Finalized only, and the ancestry of every counted block

1. A deposit is credited, and an attempt completed, failed or resolved, only from a block that is
   final: six confirmations on Bitcoin (1m:310; spec 3:138, the depth the existing specs use) on
   the node with an agreeing explorer (1m:363-372); at or below the Ethereum finalized cut on both
   providers (1m:353-360).
2. **The ancestry is the journal.** Every disposition, completion and paid-twice record carries its
   `block` (hash and height; `crates/fbx-journal/src/custody_kinds.rs:43-48`), kept as state
   (`001c:170`). Every cursor advance is a journaled `custody_cursor` with its block
   (`custody_kinds.rs:488-496`). The daemon keeps no disk of its own (`001c:223`), so it adds no
   store.
3. Every minute, for the journal's whole life, the daemon checks that each block named by a live
   disposition, completion, paid-twice record, resolution or journaled cursor still has the same
   hash at its height: on the node and a reachable explorer (Bitcoin), and on both providers
   (Ethereum). This replaces spec 3's watch window of "finality plus a day" (spec 3:98-100).
4. **What pauses the rail.** A changed hash at any of those heights. The two providers disagreeing,
   a stale head, an error or a missing answer (1m:358-359). The node diverging, behind or stalled
   (1m:367-372). The pause uses the existing causes: `node` on Bitcoin, `provider` on Ethereum
   (`crates/fbx-journal/src/custody_kinds/pilot.rs:461-472`).
5. The daemon does not report removals by itself. No automatic reorganisation handling. V7 is the
   only path.

### V7. Manual reversal and resume after a changed ancestry

1. The rail is paused (V6.4). The agent is paged at once, the owner after 5 minutes.
2. The daemon writes nothing for the affected records. It keeps an evidence file: the exact
   record positions to reverse, and for each the old block, the block hash at that height now
   read from our node and one independent source (Bitcoin: the node and an explorer; Ethereum:
   both providers, V6.3), and whether the same transfer identity is in a final block of the new
   chain.
3. The reversal waits until the new chain is itself final past every affected height, and both
   sources agree on it.
4. **Who acts.** The owner, as operator, runs the daemon's reversal command. The tool refuses
   unless it is given the evidence file of V7.2 and two operator signatures over that file's
   digest; the file and signatures are kept beside the journal and in the backup. A reversal
   naming a still-canonical credit is refused, and one with a single signature is refused. The
   daemon then posts, under its custody lease, through the existing fenced route
   (`POST /internal/v1/removed`, `crates/fbx-api/tests/internal_calls/mod.rs:120-126`; spec 1o):
   - `deposit_removed` for each disposition whose block left the chain (`001c:119`). A credit is
     taken back from the account, into debt if it was spent; an account with debt is frozen
     (`001c:57`, `:165`). House funding leaves the house (`ledgers.rs:3782-3786`).
   - `withdrawal_reopened` for each completion or resolution whose block left the chain (`001c:127`,
     `:155`, `:186`). The hold returns and the withdrawal is `in_flight` again.
   The writer refuses a removal of a disposition that is not live (`ledgers.rs:3628-3646`). It
   refuses a credit of the same transfer in another block until its removal is journaled
   (`ledgers.rs:6791-6798`).
5. A transfer that is in a final block of the new chain is then credited as a new occurrence, under
   the caps (spec 3:103-109).
6. **Before the rail resumes:** a reconciliation (V13) at a cut after the reversal shows no
   difference on every asset of the rail; no live attempt of the rail lacks a final outcome or a
   live hold; the evidence file is kept with the journal's archive. Debt may remain; the account
   stays frozen until it is paid (`001c:165`).
7. Both operators sign `rail_resumed` (1m:402, 1m:411-412).
8. **What the records cannot carry.** `deposit_removed` and `withdrawal_reopened` carry no
   operator signature and no evidence (`custody_kinds.rs:318-324`, `:409-417`; `001c:119`, `:127`,
   column "signed": no). The lease is their only authority. `rail_resumed` is signed by both
   operators but has no evidence field (`custody_kinds/pilot.rs:204-212`). So the journal shows
   that both keys resumed the rail, not what they saw. D5 accepts this gap for v0 with V7.4's
   control: the evidence file and two operator signatures kept beside the journal and in the
   backup. No new record kind is proposed here.

### V8. USDT receipt evidence

1. 1m's pinned code hash and contract checks stay (1m:327-337), as do the outcomes (1m:338-341),
   the exact-evidence rule (1m:349-352) and the two-provider rule (1m:353-360).
2. Narrowed for every USDT transfer the daemon counts, deposit or payment: at the transfer's own
   block, on both providers, the contract is not `paused`, not `deprecated`, and `basisPointsRate`
   and `maximumFee` are 0. The minute check of 1m:333-335 stays as well.
3. The transfer counts only with all of: receipt status 1; exactly the expected `Transfer` log from
   the pinned contract; the token balance change of each address involved equal to that block's
   logs for it (1m:349-352); the same block hash, receipt and log on both providers.
4. Otherwise the rail pauses (`usdt_check` or `provider`), nothing is credited, and a payment keeps
   its hold. An uncertain payment is resolved only by 1m:342-348 and 1zzc's rules.
5. **Deposit discovery asks both providers.** For each scanned Ethereum block the daemon asks both
   providers for the USDT `Transfer` logs. Logs that differ between them are a disagreement: the
   rail pauses (`provider`, V6.4), nothing is credited, and a deposit is counted only when both
   agree.

### V9. Signing devices and keys

1. The signer is a Trezor Safe 3, Safe 5 or Model T. Not a Safe 7: HWI 3.2.0 cannot open it (spike,
   "Version traps" 1). Firmware 2.13.2 was measured. The laptop pins `hwi==3.2.0` and
   `trezor==0.20.2`, on Python 3.12 with libusb and Trezor's udev rules (spike, "Owner's laptop").
2. Both seeds live in one passphrase wallet on the device, used only for FBX. The passphrase is
   typed on the device only: trezorlib with `PassphraseSetting.ON_DEVICE`, HWI without `-p`. The
   laptop client refuses to start with a host passphrase configured.
3. **Bitcoin.** The node keeps a watch-only BIP84 descriptor wallet with private keys disabled,
   built from the hidden wallet's account xpub, receive and change ranges imported. This replaces
   1m:311-317: the backend refuses a wallet that has private keys, is missing, or is not a
   descriptor wallet. There is no wallet passphrase in SSM.
4. **Ethereum.** Addresses come from the hidden wallet's xpub at `m/44'/60'/0'/0/<i>`, index 0 the
   house, index 1 the deposit (1m:318-320). No seed is in SSM. This replaces 1m:318-319.
5. A keyless daemon on the node host holds the custody lease, watches, credits, asks for
   authorizations and reconciles. A client on the owner's laptop carries each plan to the device and
   returns the signature to the daemon. The lease rules of 1zs section 2.2 and 2.3 items 1, 2 and 5
   bind the daemon. The laptop keeps the signature in memory only and sends it only to the daemon;
   the daemon discards it on any lease change (1zs 2.3 item 2).
6. The owner treats any "Unknown contract address" warning on a USDT send as a stop (spike D5).
7. Backups: the device's recovery seed and the passphrase, checked offline on the second device on
   arrival (plan section 6). No private descriptor or seed is backed up to S3. This replaces
   1m:455-458. 1m:459-463's drill becomes V14.5.

### V10. The whole-transaction comparison; only journaled bytes are broadcast

The device signs whatever it is given (spike, tamper tables A5 and B). So:

1. **Bitcoin.** When the daemon builds the PSBT it journals the attempt's complete unsigned
   transaction by `attempt_authorized` (V19.1) and records its txid; the txid is fixed before
   signing (V19.1). After signing and finalising, the
   finalised transaction's txid must equal the planned unsigned txid, and its inputs, outputs and
   fee must equal the plan's. The fee is not read from the PSBT: it is the sum of each input's
   value read from the node's own view of the outpoint (V5.2) less the sum of the output
   amounts, and the authorization holds it with those input values (V19.1); the same comparison
   runs when a signature is made again after recovery. Change goes to the journaled house
   address, never a fresh internal path (1m:313-316; custody already sets `changeAddress` to the
   house, fbx-custody `crates/fbx-custody-node/src/write.rs:833`). The client refuses any change
   path outside the imported range (spike D2). The writer's own check stays (`ledgers.rs:4598-4661`;
   1zs section 2.5).
2. **USDT.** The daemon decodes the signed bytes and compares every field with the plan: chain id
   1, nonce, both fee caps, gas limit, `to` the pinned contract, value 0, data exactly
   `transfer(destination, amount)`. It recovers the signer and requires the house address. Each
   check alone catches all four tamper cases (spike, B tamper table). The writer's chain id and
   signer check stays (`ledgers.rs:4445-4462`). **A cancel** has its own list: chain id 1; the nonce
   of the live attempt it replaces; gas limit 21,000 (1m:265-267; V16.3); both fee caps as the
   plan states, no more than F (except the one cancel at the operator-approved higher fee of
   V19.7, no more than that approved fee); `to` the journaled house address, which is the
   recovered signer (V5.1); value 0; data empty. The writer's cancellation terms are zero value
   and empty data to a house address (`ledgers.rs:2732-2741`, `:4475-4498`), signed by the sender
   (`ledgers.rs:4450-4462`).
3. A transaction that fails either check is discarded, never journaled, and the agent is paged.
4. Only bytes already in a journaled `withdrawal_prepared` inside the verified run are broadcast
   (1zs 2.2 items 3 and 7). The laptop client never broadcasts.
5. On the device the owner reads the address, amount and fee. If the device lists the change as a
   recipient (spike case 6), its address must be the house address on his packet.

### V11. The second allowlist on the laptop

1. The laptop holds its own list of the owner's withdrawal addresses, one per asset, which he
   writes from his own wallet. It is not read from the journal or the daemon.
2. The laptop derives the house and deposit addresses from the device's xpub itself.
3. The client refuses to send a plan to the device unless the destination is on its list, every
   other output (Bitcoin) pays its own derived house address, every input (Bitcoin) spends an
   output paying that house address whose value and script it reads from the node's own view of
   the outpoint, not from the PSBT (V5.2), and the plan's Bitcoin inputs are exactly the
   withdrawal's authorized outpoint set (V12.2) and are every house output unspent at the plan's
   finalized cut (V14.7), and a first attempt (kind `send`) carries a fee at or under
   `floor(0.8 × F)` of the rail's cap (V5.3, V12.1; a replacement may reach the cap). On Ethereum
   it also requires the sender to be the house address and the plan's nonce to be the house
   account's nonce at the plan's finalized cut (V14.7). One exception:
   - **A cancel.** Its destination is the house address the client derives itself (V11.2), not an
     inventory address, on either rail. The client accepts it and checks the plan under V10.2; on
     Bitcoin every output pays that house address and there is no change (V19.4). The writer
     accepts a cancel only to a house address with amount 0 (`ledgers.rs:2732-2741`, `:4475-4498`).
     On the higher-fee cancel of V19.7 the client also requires the two operator signatures and
     the evidence file.
4. This list is a second check on the writer's owner inventory (1m:110-149), not a replacement.
5. For a replacement, the client refuses unless it conflicts with every earlier live attempt of
   that withdrawal (V12.2). The one exception is a cancel under V12.8, which conflicts with every
   live attempt at its own nonce.
6. **Pause and withdrawal history.** The client takes the rail's pause state, the plan's finalized
   cut, the withdrawal's first authorization and its earlier attempts and outcomes from the
   daemon's plan or request, the only inputs beyond the device's xpub and the node's own view
   (V11.2, V11.3) and its own list (V11.1). So these checks are not independent of the daemon.
   While the rail is paused it refuses every non-cancel plan and still accepts a cancel (V11.3).

### V12. Replacement: never automatic

1. The daemon never bumps by itself. A first attempt (kind `send`, not a `bump` or `cancel`) is
   admitted only with a fee at or under `floor(0.8 × F)` of the rail's cap: the daemon asks for
   no such send above it and the laptop client refuses one (V5.3, V11.3); custody alone enforces
   the cap, not the writer (V15.4); a replacement may pay up to the cap. A stuck payment keeps
   its hold. This replaces 1m:361-362's bump and spec 3:230-233's patience rule.
2. A withdrawal has one payment nonce on Ethereum or one set of inputs on Bitcoin for its whole
   life: every attempt of it is at that nonce or spends those inputs, and a bump or cancel keeps
   it. The only exception is V12.8's. The plan is made at a finalized cut: on Bitcoin its first
   attempt spends every house output unspent at that cut, with no coin selection; on Ethereum it
   uses the house account's nonce at that cut, never a pending or locally counted nonce (V14.7). A
   bump or cancel keeps that same set or nonce, so it complies with V14.7 and shares the resource
   with the first attempt. A transaction of one of the withdrawal's own authorized attempts is not a
   conflicting spend: a send or bump that pays the destination completes the withdrawal (V12.5); a
   finalized cancel leaves its send or bump dead (V19.4). A finalized reverted USDT send, or a
   finalized
   conflicting spend by a transaction the withdrawal's own attempts do not hold (V19.4's other
   transaction id spending an input on Bitcoin, or another transaction at that nonce on
   Ethereum), is dead and does not itself fail the withdrawal. To make the withdrawal failed and
   return its hold, custody journals `withdrawal_failed` with a proof that relates
   (`ledgers.rs:6140-6169`, `6305-6338`): for a reverted send, the proof names its failed execution
   (the `attempt_execution_failed` of receipt status 0, which consumed the nonce, kept the hold
   and booked the gas once, `ledgers.rs:5515-5544`; the failure adds no fee, `:5624-5656`); for a
   finalized cancel or a conflicting spend by another withdrawal's prepared attempt, the spender
   is one of our own prepared attempts (`:6145-6169`). A conflicting spend by a transaction the
   journal does not hold does not relate: the writer sets the withdrawal
   `ambiguous` and keeps its hold (`ledgers.rs:6325-6327`), pages `stranger_spend` (plan
   1zzc:152), and that spend also stops the rail under V13.5. A new payment after a failed
   withdrawal is a new withdrawal request with its own authorization.
   The writer refuses every authorization once the withdrawal is `failed` (`ledgers.rs:1331-1338`),
   but a USDT failed execution that has no relating `withdrawal_failed` yet leaves it `in_flight`
   or `ambiguous` (`ledgers.rs:5515-5527`) and admits a later `send` at a higher nonce
   (`ledgers.rs:2753-2757`, `:2773-2782`); on Bitcoin the writer requires only that a later
   attempt overlap every earlier authorization (`ledgers.rs:2749-2752`), not the same set. So
   until gap G11's writer rule (slice S1f) lands, custody enforces the one-payment-nonce and
   one-set rules: the daemon asks for no second payment authorization of that withdrawal and
   builds every Bitcoin attempt from the withdrawal's first authorized input set, and the laptop
   client refuses a plan at another nonce or over another input set, taking the withdrawal's
   first authorization and its earlier attempts from the daemon's plan (V11.6, not independent of
   the daemon). Gap G11 has the writer refuse any authorization of a withdrawal at a nonce or
   input set other than its first authorization's.
   A replacement is made only on the owner's command. It is a new attempt of the same withdrawal:
   kind `bump` (or `cancel`) at the same nonce on Ethereum, or spending those same authorized
   inputs on Bitcoin. Before it is authorized:
   - the original attempt's `withdrawal_prepared` is inside the verified run (the backup is
     verified first). A recovery cancel under V19.4 of an attempt that was never prepared is
     exempt from this condition when all hold: the attempt is authorized, no `withdrawal_prepared`
     exists for it, it is past its expiry (the writer's 60-minute age, V19.4), and the operator
     records that the device was not asked or the signature is not recoverable (V9.5, V14.2); a
     false record is harmless because V19.4 decides paid or dead from the final chain transaction.
     Then the cancel is authorized, prepared and broadcast as V19.4 states, and the rail resumes
     after it is final on a clean reconciliation and the two-key `rail_resumed` (V13.4, V19.4);
   - the replacement is fenced. The writer's real rule: on Bitcoin the new outpoints must overlap
     every earlier authorization of the withdrawal (`ledgers.rs:2749-2752`); on Ethereum a `send`
     needs no live attempt and no overlap with any earlier attempt (`ledgers.rs:2753-2757`), and a
     `bump` or `cancel` needs overlap with at least one live attempt (`ledgers.rs:2758-2762`);
     another withdrawal's live reservation of the same outpoints, or of a nonce for the same
     sender, is refused (`ledgers.rs:2770-2772`, `:2847-2874`), and a stale fence is refused
     (`ledgers.rs:2767-2769`). The laptop client requires a replacement to conflict with every
     earlier live attempt of that withdrawal (V11.5). The daemon asks for no other authorization
     from the house while the replacement is open (one attempt at a time per sender, 1m:361).
3. The replacement follows V10: authorized, its record inside the verified run before the device
   signs, its signed bytes journaled and inside the verified run before broadcast.
4. Both attempts are kept and watched until one is final. No `withdrawal_cancelled` once an attempt
   is authorized (1zs 2.2 item 5).
5. The hold stays until final chain evidence names the winner and its fee: a completion naming that
   attempt, with the actual gas on Ethereum (1zr check 6, `001zr:206-211`). A payment that cannot
   be explained stays `ambiguous` and is refunded only by a failure that relates (plan 1zzc
   section 4).
6. A replacement whose fee would pass the cap is not made, except the one cancel at an
   operator-approved higher fee of V19.7. Else the hold stays and the agent is paged (1zzc
   prove-on run 4, `001zzc:523`).
7. Issues #518 (paying twice) and #521 (releasing an ambiguous payment), which the plan lists under
   its risks 3 and 4 and gate 10, are decided before funding (V2.8).
8. **The multi-nonce cancel exception (decision D11).** Custody spec 6 (section 2, "One payment
   resource and Ethereum reopening") asks for a cancel-only path for a restored or reopened
   withdrawal with more than one live nonce. The overseer adopts it as custody states it. It is
   the only case in which a withdrawal may hold attempts at more than one nonce.
   - **How it arises.** A reopening revives an earlier nonce: a failed execution's or a
     `not_paid` resolution's reopening revives its attempts and their nonce (`reopened`,
     `ledgers.rs:5847-5879`). The writer's own test authorizes a send at nonce 8 after a
     `not_paid` at nonce 7, reopens the resolution and holds both nonces live
     (`reopened_resolution_revives_its_nonce`, `ledgers.rs:8536-8557`). A restore carries such a
     journal as it was.
   - **How far it reaches.** A reopening or a restore only revives what the journal holds. A
     second nonce exists only if the writer authorized an attempt there. Today's writer does,
     after a failed execution or a `not_paid` resolution, because a `send` needs no live attempt
     and no overlap (`ledgers.rs:2753-2757`). S1f refuses it on a Money v0 journal and its twin
     (G11), from launch and in replay. So on those journals a reopening or a restore can never
     leave two live nonces, and this case cannot arise there. It can arise only on a journal
     that holds a second-nonce authorization S1f did not judge. The rule stays so that such a
     journal has one defined exit.
   - **No journal on the money release reaches it (decision D11, round 8 review).** The release
     that carries money launches no pilot-rules journal but Money v0's: on main the writer
     refuses every pilot-rules launch (`pilot_launch_refusal`, `writer.rs:323-328`), and on
     q/s1b1 e45b85cb it takes only a declared Money v0 profile (`writer.rs:327-335`); S1b part 3
     adds only the twin (V18.6). The custody manual daemon validates the journal answer and the
     launch pin before it opens a wallet (custody spec 6, D9 to D12, "Listener"), and on this
     release the only manual profiles are `money_v0` and `money_v0_rehearsal` (G13). S1f governs
     both. So no journal exists on that release on which the case can be built or rehearsed.
     Its pre-funding proofs are therefore S1f's two, which show that the case cannot arise.
     Custody spec 6 retires its multi-nonce slices S9g1 and S9g2, the mixed-outcome inventory of
     S10f4 and section 5's mixed-nonce rehearsal for Money v0; they are not gates of this plan.
     Should two live nonces ever be seen on a Money v0 journal or its twin, that is an S1f
     fault: the rail is paused and stays paused, since neither operator signs `rail_resumed`
     over it (V13.4), and closing under V17.2 to V17.4, which lists each live attempt, is the
     exit.
   - **The rule.** The rail stays paused. Only owner-commanded house cancels are admitted: one
     per live nonce, in ascending nonce order, each at the house account's nonce at the
     finalized cut (V14.7). Each conflicts with every live attempt at its own nonce. The next
     cancel proceeds once the current nonce has final evidence (V6). Accounting follows once
     every affected nonce is decided: each outcome is booked through a completion, a paid-twice
     record or a related failure (1zs section 2.4; 1zzc sections 4 and 5). Accounting cannot
     come first: a failure must name every live paying attempt (`ledgers.rs:6233-6265`), so a
     finalized cancel at one nonce cannot be booked while a later nonce is live. No send or bump
     is admitted, and the rail does not resume early. Every affected nonce
     stays watched, also after a completion, and an already signed payment that lands is booked
     through those routes. If a payment completes the withdrawal before the next cancel, the
     writer refuses any further authorization of it (`may_authorize`, `ledgers.rs:1331-1338`),
     and the rail stays paused while that nonce lacks final evidence. The hold is released only
     by a chain-proven outcome.
   - **Mixed outcomes close under V17.** A finalized cancel at one nonce followed by an already
     signed payment at a later nonce can leave the cancel's gas unbooked: a failure must name
     every live paying attempt (`ledgers.rs:6233-6265`), and a failure after completion is
     refused (`ledgers.rs:6226-6232`). Both the USDT and ETH rails
     stay paused, and the case closes under V17.2 to V17.4: the acknowledgement lists each
     unresolved item, and the signed final reconciliation shows the unbooked gas and the ETH
     house difference.
   - **Against the other rules.** V12.2's one payment nonce holds for every authorization S1f
     admits; this rule authorizes no new nonce, it fences nonces the journal already holds. V20's
     one live withdrawal per rail is untouched: the attempts are one withdrawal's, on a paused
     rail. Today's writer admits each such cancel: a `cancel` needs overlap with one live attempt
     of its withdrawal (`ledgers.rs:2758-2762`), amount 0 to a house address (`:2732-2741`), is
     exempt from the pause (`:2713-2715`) and is prepared under the cancellation terms
     (`:4475-4498`). The client's rule that a replacement conflicts with every earlier live
     attempt (V11.5) has this one exception.
   - **S1f's rule and this case.** S1f compares each authorization with the withdrawal's first
     authorization. A cancel at the first authorization's nonce is not "another nonce", and S1f
     admits it. A cancel at a later live nonce is another nonce, and S1f would refuse it; but on
     a journal S1f governs no later nonce can exist, and every other journal keeps today's
     rule, which admits the cancel. So S1f carries no exception. Bitcoin has no such case: every
     later authorization overlaps every earlier one (`ledgers.rs:2749-2752`).

### V13. Reconciliation at one position and one cut

1. Spec 3's reconciliation stays (spec 3:238-249), with its record (`custody_kinds.rs:522-544`).
   Each run fixes one journal position W and one finalized height H per rail. The custody side
   reads the journal's balances and attempts at W (gap G8; slice S1d closes it).
2. It names, per asset: the house address balance; the deposit address balance; ETH gas at every
   address; every attempt broadcast but not final at H (in neither side); every attempt final at H
   but not completed at W (`final_unjournaled_out`); every deposit final at H but not disposed at W
   (`final_unjournaled_in`); foreign tokens (listed, in no equation).
3. Owed at W includes two groups: amounts owed to the customer (the account's balance and holds,
   suspense, and debt as negative) and the exchange's own accounts (the fee account and the house)
   (spec 3:79-81; `001c:158`).
4. **A shortage or a surplus** pauses every rail of the asset and its fee coin (the writer does this
   on any non-zero difference, `ledgers.rs:7234-7248`; 1m:409, 1m:559). The agent is paged at once,
   the owner after 5 minutes. The rail resumes only once the cause is written down, a later
   reconciliation is clean, and both operators sign `rail_resumed`.
5. **A spend the journal does not hold.** A spend of a house or deposit output by a transaction
   the journal does not hold — for example the owner using his own wallet while the journal is
   open, or a restore that lost an attempt — stops that rail. The daemon's reconciliation
   detects it and the rail pauses (`rail_paused`, `ledgers.rs:2997-3001`); the agent is paged;
   while the rail is paused the writer refuses every non-cancel authorization
   (`ledgers.rs:2713-2715`) and the laptop client refuses every non-cancel plan (V11.6), taking
   the pause state from the daemon (V11.6, not an independent check); the exit is closing under
   V17. The stop is the daemon's pause and the writer's refusal while paused, not a writer
   state of its own: `rail_resumed` lifts any pause (`ledgers.rs:3002-3005`), and reconciliation
   cannot come out clean while the journal lacks the spend (V13.4's clean-reconciliation
   condition is not met), so the operators do not sign `rail_resumed` (V7.4, D5's procedure).
   The gate test `an_unjournaled_spend_of_a_house_or_deposit_output_stops_its_rail` tests the
   daemon's detection and pause request, the writer's pause and its refusal of a new non-cancel
   authorization, the laptop client's refusal of a non-cancel plan given the daemon's pause state
   and its acceptance of a cancel; it does not test a writer refusal of `rail_resumed`.

### V14. Recovery

1. A restore follows plan 1zp: the restore order (`001zp:165-186`), the proofs before reopening
   (`001zp:264-277`), money waiting for the full audit (`001zp:797-809`), restore to the end of
   the archived WAL (`001zp:174-179`, `001zp:130`) and every rail paused until the two-key resume
   (`001zp:741`, `001zp:852`). Money v0 does not rely on proving the restored snapshot is the
   newest backup (V14.7).
2. Before any rail resumes after a restore, every exposed address, authorization and signed
   transaction is recovered and fenced under V19:
   - from the restored journal: every `deposit_address` and `house_address`, every live
     `attempt_authorized` with its complete unsigned transaction (V19.1) and every
     `withdrawal_prepared` (the watch view carries them, `001c:223`);
   - from the chain at a finalized cut: every address in the watch-only wallet's imported ranges and
     Ethereum indices 0 and 1, with its balance and history since launch; for each authorized
     attempt, whether its outpoints or nonce were spent, and by which transaction;
   - the laptop: the client is restarted under D4 option A, so it is a new lease holder and holds
     no signature; no signed copy exists outside the journal (1zs 2.3 item 3).
3. Every authorized attempt not proven final or dead is live. Before a rail resumes, V19.4
   requires each authorized attempt without `withdrawal_prepared` to be signed again from the same
   journaled unsigned transaction and journaled as prepared, or fenced; an attempt that is neither
   blocks resume and every new withdrawal on that rail. A mined signature that was never prepared
   is journaled by R1x (1zs section 2.4; 1zzc section 4 item 4).
4. The journal is compared with the chain: a clean reconciliation (V13), and every transfer to an
   exposed address since launch has a live disposition or is listed as final and unjournaled.
5. The recovery device signs from the seed and passphrase in the rehearsal (plan gate 12).
6. `fbx-recover-at` is never used. It is a test fixture and refuses every mainnet journal
   (`001y:17-20`; absent from the real-money image, `001zp:297`).
7. **A lost authorization in a restore.** Money v0 does not rely on a proof that the restored
   snapshot is the newest backup (custody spec 6 asks for it): plan 1zp restores PostgreSQL from
   pgBackRest B1 with continuous WAL (`archive_timeout=60`, `001zp:130`), so up to the last
   unarchived stretch of the journal (about 60 seconds of WAL) can be lost even from the newest
   backup, and an authorization journaled in that stretch may already be signed and broadcast. A
   restore still follows 1zp: it restores to the end of the archived WAL (`001zp:174-179`) and
   every rail stays paused until the two-key resume (`001zp:741`, `001zp:852`). The rule makes a
   lost attempt harmless by construction:
   - **Bitcoin:** every new payment (a withdrawal's first attempt) spends every house output
     unspent at the finalized cut its plan is made at, with no coin selection (V5.2, V11.3,
     V12.2). Every attempt of the withdrawal keeps that same input set (V12.2); a replacement
     (`bump` or `cancel`) spends the same inputs (V12.2, V19.4, V19.7), so it complies and shares
     every input with it. Any attempt lost by a restore shares an input with every later attempt,
     so at most one of them can be mined.
   - **Ethereum (USDT and ETH):** every new payment uses the house account's nonce at the
     finalized cut its plan is made at, never a pending or locally counted nonce (V5.3, V11.3,
     V12.2). Every attempt of the withdrawal keeps that nonce (V12.2, V19.4, V19.7). A lost
     attempt at that nonce conflicts with the next one.
   - If the lost attempt is mined, the journal does not hold that house spend: V13.5's check
     stops the rail and the exit is closing under V17.
   - If house funding arrives between two payments (V4.2, V16.4), a newer payment's finalized
     cut still sees every output an earlier lost attempt would spend unspent (any other spend of
     it is unjournaled and stops the rail, V13.5), so the newer payment spends a superset of that
     lost attempt's inputs and the shared-input property holds; a replacement keeps the first
     attempt's input set (V12.2) and the next new payment includes that superset.
   - **Who enforces it today.** The daemon builds the plan at the finalized cut from the node's
     and providers' view (V5.2, V5.3) and the laptop client checks the plan (V11.3, V11.6). The
     writer cannot check that a Bitcoin authorization's outpoints are every house output unspent
     at a finalized cut, or that an Ethereum authorization's nonce is the house account's nonce at
     one: `attempt_authorized` carries only outpoints or a nonce
     (`custody_kinds/pilot.rs:157-173`), the writer holds no set of the house's unspent outputs or
     the house account's nonce, `bitcoin_terms` and `ethereum_terms` compare only with the
     authorized outpoints or nonce (`ledgers.rs:4616-4659`, `:4463-4502`), and it does not read
     the house balance (`ledgers.rs:2686-2789`, V20.2). Gap G12 (slice S1g) closes this before
     real funding.

### V15. Caps (proposed; owner decision)

1. The launch's limits for BTC and USDT (`deposit_day`, `day`, `exchange_day`, `net`) are at or
   under the caps D2 sets (proposed: **50,000 sat** and **20,000,000 micro-USDT**, 20 USDT;
   inside plan 1zs's maxima, `001zs:662-665`). A later two-key `limits_changed` may lower them;
   an equal one is refused (`ledgers.rs:3396-3400`). **Proposed; the owner has not confirmed
   (owner decision D2).** Today's writer requires 1zs's exact launch values
   (`ledgers.rs:1642-1682`, `:1686-1695`) and refuses a pilot-rules launch
   (`writer.rs:314-328`); S1b replaces that check for the Money v0 profile (V18.1).
2. The holdings stop stays at **US$100**, resuming under US$90 (1m:205-211). **Proposed as
   unchanged; owner decision.** Phase 2 at US$500 is deferred (section 3).
3. What bounds a mistake. These layers are not independent; several share one input.

| Layer | What enforces it | What it bounds | Weakness |
| --- | --- | --- | --- |
| Writer | `net`, `day`, `exchange_day`, `deposit_day`, narrowed once by a two-key `limits_changed` | Credits (`net`, `deposit_day`) and withdrawals (`day`, `exchange_day`): 50,000 sat, 20 USDT | `day` resets each UTC day; `net` frees after a withdrawal (1zs 3.3, `001zs:682-683`) |
| Writer | Two-key owner inventory with a 24-hour delay (1m:110-149) | Destinations: his addresses only | A wrong address entered at set-up |
| Daemon and laptop client | Whole-transaction comparison (V10) and the second allowlist (V11) | The exact bytes | Both read one plan; V11.2 derives the house address from the device to narrow this |
| Daemon and laptop client | The send-fee headroom: a first `send` at or under `floor(0.8 × F)` of the rail's cap (V5.3, V11.3, V12.1) | First sends' fees: 4,000 sat of 5,000 sat on Bitcoin; `maxFeePerGas` at `floor(0.8 × F)` wei on USDT | They share the daemon's inputs (V11.6); the writer checks neither the cap nor the headroom (V15.4), so neither is independently checked |
| Custody settings | The fee caps: F on USDT and 5,000 sat on Bitcoin, read from the custody settings file (V15.4) | Each attempt's fee, except V19.7's one approved cancel | The writer holds neither cap; the Chain row bounds a fee error by the house's funding |
| Device | He reads address, amount and fee | Each send | Relies on him noticing; no fee warning even at 100 times (spike A5 case 4) |
| Chain | Funded only to V16's amounts | Everything | The funding itself must be priced right (V2.6) |
| Monitor | Funding stop on priced holdings (1m:205-211) | Addresses shown | Cannot undo a broadcast; arrivals at a shown address still land |

4. **Where the fee caps live (decision D12).** Custody alone enforces both fee caps; the writer
   holds neither. No exchange crate holds F or a Bitcoin fee cap: the only `max_fee_per_gas` is a
   parsed transaction's field (`crates/fbx-journal/src/transaction.rs:50`), compared only with a
   receipt's gas price (`ledgers.rs:978`) (checked at main 57fe97f3 and q/s1b1 e45b85cb).
   - **Bitcoin.** The cap is the custody setting `FBX_BITCOIN_FEE_CAP`, a required whole number
     of satoshis (fbx-custody main 3f6189a `crates/fbx-custody-manual/src/main.rs:159-161`,
     `:390`). Money v0 sets it to 5,000 (V5.3).
   - **USDT.** F is a custody setting that the custody USDT path adds (custody slice S8a). No
     custody setting holds F at fbx-custody main 3f6189a.
   - **Who reads them.** The custody daemon reads both from the custody settings file the money
     stack renders for it. The preflight reads the same file (V2, V16.3). The launch terms do not
     carry them.
   - **Why not the writer.** A terms-file key is not in the frozen `launch` record (V18.5 on
     branch q/s1b1), so replay could not check a cap the live writer checked. And on Bitcoin the
     fee an authorization states is computed from input values the daemon reads (V19.1), so a
     writer check would not be independent of the daemon there. A fee error stays bounded by the
     house's funding (V16, the Chain row above) and by the owner reading the fee on the device.

### V16. Funding (proposed; owner decision)

1. One-shot funding, no replenishment:

| Asset | House address | Deposit address | Total |
| --- | --- | --- | --- |
| BTC | 30,000 sat | 30,000 sat | 60,000 sat |
| USDT | 20 USDT | 20 USDT | 40 USDT |
| ETH (gas) | 0.005 ETH | none | 0.005 ETH |

   The plan states the totals and the USDT split. The BTC split is proposed here: with the 4,000
   sat send fee cap (V5.3), a 30,000 sat house pays a withdrawal of at most 26,000 sat
   (`python3 -c "print(30000-4000)"`). A replacement at the 5,000 sat cap needs amount plus 5,000
   sat, so it fits a withdrawal of at most 25,000 sat; a larger withdrawal can instead be cancelled
   at the rail's 5,000 sat cap, since a cancel needs only its own fee (V5.3; the headroom V19.7(b)
   sets applies only to a fee above the cap, so it does not block an at-cap cancel). When that
   cancel finalizes, the failure naming it returns the hold (V12.2); if network fees stay above
   the cap, V19.7(a) waits or (c) closes under V17.2. A Bitcoin balance above 26,000 sat
   cannot leave through the normal path; its remainder closes with V17.2's signed acknowledgement.
   **Owner decision.**
2. At the plan's prices (US$48,000 a bitcoin, US$1,600 an ether) the total is about US$77:
   `python3 -c "print(60000/1e8*48000 + 40 + 0.005*1600)"` gives 76.8. The preflight prices it
   again on the day (V2.6).
3. F, the maximum fee per gas, is set before launch. **Owner decision; proposed 20 gwei.** The
   ETH house must cover the largest per-authorization reserve of V5.3: a send at `floor(0.8 × F)`
   with one cancel at F is `90,000 × floor(0.8 × F) + 21,000 × F` wei, and a bump at F (90,000 F)
   with one cancel at F is 111,000 × F; the larger is 111,000 × F. At 20 gwei that is
   2,220,000,000,000,000 wei
   (`python3 -c "print(111000*20*10**9)"`), under 0.005 ETH; 0.005 ETH covers F up to about
   45 gwei (`python3 -c "print(5*10**15/111000/10**9)"`). The preflight reads F and
   `FBX_BITCOIN_FEE_CAP` from the custody settings file (V15.4). It refuses a launch whose F
   passes this, whose Bitcoin cap is above 5,000 sat (V5.3), or whose settings file lacks
   either.
4. Each house funding is admitted by the preflight against these totals with a durable reservation
   per transfer, reconciled with the chain on every start, as 1m:233-260 states for the profile,
   read with these amounts. An arrival is always recorded (1m:249-251).
5. This replaces the US$300 lifetime budget (1zs 3.6) and 1m:212-213 for the money journal.

### V17. Closing

This replaces 1m:484-488 (sweeps and top-ups go on during closing), 1m:491-496 (sweep USDT to the
house before withdrawing) and 1m:497-502 (remainders wait for spec 3e; last reconciliation, then
pause) for the money journal. Step 1's deposits-stop order and step 2's empty book stay.

The principle closing rests on: in Money v0 the only customer is the owner. Every withdrawal pays
an address the owner enrolled as his own. That the address really is his is an operational
assumption, held up by the two-key enrolment with its 24-hour delay (1m:110-149) and his check of
each address on the device, and V15's table already names a wrong enrolment as the weakness; a
withdrawal to a wrongly enrolled address pays whoever controls it. A withdrawal or cancel that
lands late, after closing, also pays a network fee to miners or validators. So by closing, nothing
can leave the owner except network fees and what a wrong enrolment already exposes; what closing
must guarantee is that nothing is hidden. This holds only while there is one customer; the rule
must be redone before any second customer. The acknowledgement below never replaces the rules that
apply while the journal is open (V9, V10, V11, one live withdrawal per rail).

1. **Withdraw the balance.** Before closing, the owner withdraws his whole balance through the
   normal withdrawal path: journaled, device-compared and to his enrolled inventory addresses (V10,
   V11; 1m:110-149). A remainder the house cannot pay or that is below the withdrawal minimum
   (V5.5) cannot leave by that path and stays for V17.2's signed acknowledgement. A balance that
   cannot be withdrawn because a live attempt on that rail blocks a new withdrawal (V20.1) also
   stays for V17.2's signed acknowledgement. An unattempted
   withdrawal request and its hold are released by the owner's cancel route,
   `DELETE /v1/withdrawals/{id}` (`crates/fbx-api/src/http.rs:2604-2607`, `:6497`): the writer
   accepts it only while the request is `Requested` with no authorization
   (`crates/fbx-server/src/ledgers.rs:4010-4037`), sets the withdrawal cancelled and returns the
   hold (`crates/fbx-server/src/ledgers.rs:6534-6550`); the route's test shows the hold returned
   (`crates/fbx-api/tests/http.rs:8750-8776`). Both operators sign `rail_closing` on each rail
   (1m:401). Every withdrawal while the journal is open pays an enrolled inventory address; a
   cancel (including the recovery cancel of an expired attempt) pays the device-derived house
   address (V11.3). Both pass the same whole-transaction device comparison and second allowlist
   (V10, V11). The writer requires a journaled withdrawal's destination to be an active inventory
   address at request (`book.rs:1450-1455`) and preparation, except for a cancel, a house
   operation, an expired attempt or a recovery preparation (`ledgers.rs:4406-4415`).
2. **When closing is allowed.** Closing is allowed when every amount owed to the customer in
   V13's sense (customer balance, holds, suspense, debt) is zero and every withdrawal request is
   completed, failed or cancelled and every attempt is paid or dead under V19; or when each thing
   that is not so is listed, one line each with its amount and identifier, in the owner's signed
   acknowledgement kept with the closing evidence: a remaining balance (including a balance
   blocked by a live attempt on its rail, V20.1); a suspense amount (for example a deposit
   below the minimum, `ledgers.rs:6733-6736`); a debt; an open withdrawal request with its hold
   (the owner may instead release an unattempted request with its hold through the cancel route
   in V17.1); and a live attempt, with its journaled unsigned transaction id (Bitcoin) or sender
   and nonce (USDT). The journal holds those under V19.1; gap G6 (V19.2) closes in S1c before
   launch. The final reconciliation (V17.3) lists the same items. The exchange's own accounts —
   the fee account and the house — are not claims of a customer; they need not be zero at
   closing; their balances at the cut are listed in the final reconciliation (V17.3) and belong
   to the owner. With this, the owner can close once the final reconciliation at a finalized cut
   can be produced; that cut needs the node and the independent source for both chains (V6.1).
   While a source is unavailable, closing waits: every rail is paused, nothing new is authorized,
   and the journal stays open until the evidence can be produced.
3. **Final reconciliation.** A final reconciliation at one position and one cut (V13), taken after
   the closing write fence (gap G9; slice S1e closes it), at the fence's position W — the final
   reconciliation is the one record admitted after the fence — lists every address the journal
   used (house and deposit per rail) and every address in the watch-only
   ranges, with its balance on chain, the balances of the exchange's own accounts (the fee
   account and the house) at the cut, and the items of V17.2 that are not zero, one line each
   with its amount and identifier, and both operators sign that list's digest. The snapshot at
   that position is kept. A deposit confirming after that cut is not credited (V6 needs that
   cut) and is among the leftovers V17.5 leaves to the owner.
4. **Closed for good.** Then every rail is paused and the journal is closed for good (G7). Today's
   code has no closed state: `rail_closing` stops orders, credits and address display only, leaves
   withdrawal requests and preparations open (`ledgers.rs:1764-1812`, `:6621-6625`, `:9721-9781`),
   and no record lifts it (`ledgers.rs:3042-3050`). So a reopen is not refused by the code. The
   outside control is the journal volume made read-only and its launch hash listed as closed in
   the runbook (G7).
5. **After closing.** After closing, the exchange's software sends nothing. The owner moves the
   leftovers himself with Trezor Suite on his own computer, with what V21.3 names he needs; those
   transfers are outside this spec's rules, and V19.3's statements apply only to exchange
   operations while the journal is open. Before the owner spends from the house address after
   closing, he checks each live attempt listed in the acknowledgement from finalized chain
   evidence, as V19.4 states: on Bitcoin, whether a finalized transaction spends one of its inputs,
   the journaled transaction id meaning paid and another transaction id spending an input meaning
   dead; on USDT, whether a finalized transaction from the house address at that nonce is the
   journaled unsigned transaction (paid, with V8's evidence), a failed execution or an empty
   self-send (dead), or otherwise uncertain (resolved only by 1m:342-348 and 1zzc). A pending
   transaction is not evidence: a pending replacement can lose to the original withdrawal, and a
   confirmation can be reorganized, so he waits until it is final. If he wants a live attempt dead,
   he spends one of its inputs (Bitcoin, with the wallet's coin control) or sends any transaction
   at that nonce (Ethereum), and waits until that transaction is final. That is his own act with
   his own wallet. He may note their transaction ids beside the closing evidence. Dust that costs
   more to move than it is worth may be left by the owner's choice; it is listed in the final
   reconciliation (V17.3).
6. **The closing acknowledgement (slice S1j; decision D13).** V17.2's signed acknowledgement is
   this file.
   - **Who signs, with which key.** The owner writes it and signs it first with his operator key;
     the second operator signs it too. Both keys are the launch terms' two operator keys
     (`custody.rs:510-522`), and both sign through `fbx-operator` and ssh-agent, the path every
     operator record takes (`sign`, `crates/fbx-operator/src/lib.rs:594-617`). Two signatures are
     the same control as V7.4's and V19.7's evidence files, so no single key can close past an
     open item. The device does not sign it: while the journal is open the device signs only
     journaled unsigned transactions (V19.3).
   - **Format.** One JSON file with `kind` `"closing_acknowledgement"`, `launch_hash`,
     `generation`, `position`, `cuts`, `items` and `operators`. `position` is the final position
     W. `cuts` holds one entry per rail with its finalized height and block hash, the cuts the
     durable closing evidence binds to W (custody spec 6, "Reconciliation, funding stop and
     closing"). Each item has `item` (`balance`, `suspense`, `debt`,
     `request` or `attempt`), `asset`, `amount` (a decimal string in base units) and `id`. The
     `id` is the account for a balance or a debt; the transfer identity and occurrence for
     suspense; the withdrawal id for a request; and for an attempt the withdrawal id, the attempt
     number and the journaled unsigned transaction id (Bitcoin) or sender and nonce (USDT). An
     attempt's `amount` is its authorized amount (`custody_kinds/pilot.rs:157-173`). Items are
     sorted by `item`, `asset` and `id`, with no repeat. Each signature covers the SHA-256 of a
     fixed domain string, the launch hash, the generation, W, the cuts and the file's canonical
     bytes without `operators`. So a signed file names the one position and the cuts its items
     were read at.
   - **Where it is kept.** Beside the journal, in the backup and with the closing evidence of
     V17.3, as V7.4's evidence files are.
   - **When it is made and checked.** At W, not before it. Custody spec 6's order is: the write
     fence, then the drain of admitted work, and only then W is fixed and the cuts are bound to
     it; both operators then sign the final inventory digest (custody spec 6, "Reconciliation,
     funding stop and closing"). Work admitted before the fence can still change the open items
     during the drain: a request admitted just before the fence is open at W, and a listed live
     attempt can complete. So the owner drafts the acknowledgement from the open items at W and
     the bound cuts, after W is fixed. The custody closing code checks it after W is fixed and
     before either operator signs the final inventory digest (row S10e).
   - **Who checks it.** The custody closing code. Both signatures must verify against the
     journal's two operator keys for this launch hash and generation; `position` must be W and
     `cuts` the cuts the closing evidence binds to W; and the items must equal, one for one, with
     the same amount and identifier, the open items of V17.2 at W and those cuts, which V17.3's
     final reconciliation lists again. A missing, extra or changed item, another position or cut,
     or a single signature, refuses closing. `fbx-operator` verifies both signatures before it
     reports the file complete, as it does for a record (`verify`, `lib.rs:625-644`).
   - **A mismatch.** The fences cannot be undone, so the check is never repeated before W. A
     mismatch is repaired by a new acknowledgement at the same W and cuts, signed by both
     operators. Custody spec 6 admits it after W as closing evidence: only closing evidence and
     rail pauses are permitted after W, and a closing that cannot verify its inventory waits
     until the owner's signed acknowledgement lists each open item. Closing waits meanwhile,
     with obligation writes and sends blocked.
   - **The slices.** Slice S1j (new, closing acknowledgement) adds `fbx-operator acknowledge`,
     which drafts the file from the items given, shows each line in plain words and signs it;
     today the tool has no such command (`crates/fbx-operator/src/main.rs:9-16`). The closing
     check and five of V17(b)'s six proofs belong to custody row S10e, beside its
     `closing_waits_for_both_cuts_and_lists_acknowledged_items`; the cancel-route proof belongs
     to queue slice s1v7.

### V18. Launch

1. **Profile.** A new launch-terms profile for Money v0 is the only way a mainnet rail may appear
   in launch terms. It is accepted only when all hold:
   - custody is the manual signer: no spending key or seed is on any server. Spec 1p section 6
     step 5 draws the wallet passphrase and BIP-39 seed, writes both to SSM and runs `createwallet`
     with private descriptors (`001p:177`); step 8 checks the seed's index-0 address from that
     backup (`001p:180`); the key table puts the private descriptors and the Ethereum seed in SSM
     (`001p:150-151`). V9 replaces these: the device holds both seeds and the node imports only
     the hidden wallet's xpub watch-only (`V9.3`, `V9.4`).
   - the four caps for BTC and USDT (`deposit_day`, `day`, `exchange_day`, `net`) are at or under
     the D2 values (V15.1).
   - both operator public keys are present: two rising, differing canonical Ed25519 points
     (`custody.rs:510-522`).
   - the asset rails are exactly `BTC/bitcoin` and `USDT/ethereum`, and the only other rail is the
     ETH gas rail `ETH/ethereum`: the three `MAINNET_RAILS` (`custody.rs:13`), with Tether's pinned
     contract on `USDT/ethereum` (`custody.rs:559-563`). The ETH rail is needed for the fee coin
     (`ledgers.rs:1205-1211`) and the house's `house_funded` classification (`ledgers.rs:6723-6728`).
     No test or rehearsal rail is mixed in (`custody.rs:529-536`).
2. **Renderer and check.** A launch renderer writes the terms from a reviewed input file. A launch
   check command refuses any other combination (operator keys, caps, rails, image). Both run
   offline. Today's `deploy/aws/launch-terms.sh:15-28` writes hard-coded testnet4 terms from two
   keys; `crates/fbx-api/src/launch_terms.rs:110-130` refuses a mainnet rail; the writer refuses
   every pilot-rules launch (`writer.rs:314-328`, `:567-569`); and `fbx-operator` has no launch
   command (`crates/fbx-operator/src/main.rs:9-16`; `draft` starts from a mainnet pin,
   `crates/fbx-operator/src/lib.rs:325-327`). S1b builds them; spec 1p section 16 item 1 calls the
   operator command line unbuilt (`001p:370`).
3. **Proof.** Launch, stop, restart and replay from the resulting journal on the real host image.
   Refusals: a server-side key is configured; a cap is above the limit; a testnet rail is mixed
   in; an upgrade tries to add a mainnet rail to an existing journal (today refused,
   `record.rs:740-748`). See the gate table's slice S1b launch path.
4. **Only this profile.** A `format_upgrade` naming a mainnet rail stays refused
   (`record.rs:740-748`).
5. **Profile encoding.** Slice S1b part 1 encodes the profile in the launch terms file (branch
   q/s1b1, V18.5 there). The twin below uses that encoding.
6. **The rehearsal twin (slice S1b part 3; decision D10).** Section 5's row "All" needs a dress
   rehearsal on testnet4 and Sepolia, V17's row a closing rehearsal there, and V19.6 a crash
   rehearsal. But V18.1 admits no test rail in the Money v0 profile, and the writer refuses every
   other pilot-rules launch (`crates/fbx-server/src/writer.rs:314-328`; on branch q/s1b1,
   `pilot_launch_refusal` takes a declared Money v0 profile and nothing else). So no journal
   exists to rehearse on. The rehearsal twin is that journal, and those three rehearsals run on
   it.
   - **The same rules.** It keeps every Money v0 rule: one account, the manual signer, the four
     caps for BTC and USDT at or under 50,000 sat and 20,000,000 micro-USDT (V15.1), and the same
     refusals: a second `pilot_account_enrolled`, a `limits_changed` above the limits in force,
     an authorization without S1c's complete terms, and S1f's one payment resource. Only the
     chain differs: S1c's terms take the rehearsal chain's id and the rail's own token in place
     of chain id 1 and Tether's pinned contract.
   - **One rehearsal set, never a mainnet rail.** Its rails are exactly one of the two sets of
     `REHEARSAL_RAILS` (`crates/fbx-journal/src/custody.rs:16-27`): `BTC/bitcoin-testnet4`,
     `ETH/ethereum-sepolia` and `USDT/ethereum-sepolia` for the rehearsals above, or
     `BTC/bitcoin-regtest`, `ETH/ethereum-anvil` and `USDT/ethereum-anvil` in CI. `Custody::new`
     refuses a mainnet rail mixed with a test rail (`custody.rs:529-536`), and pilot rules take
     one rehearsal set exactly (`with_pilot_rules`, `custody.rs:605-611`).
   - **The terms file.** A terms file declares the twin with the top-level key
     `money_v0_rehearsal`, holding the same object as `money_v0`: `{"accounts": 1, "signer":
     "manual"}`, and no other key. A file with both keys is refused, and so is
     `money_v0_rehearsal` on rails that are not one rehearsal set. `money_v0` keeps its meaning.
     A terms file with a rehearsal set and neither key keeps today's path. A declared key, not
     the rails alone, decides the profile, so the reviewed input states which journal it
     launches and the launch check compares a declared profile.
   - **What replay derives it from.** The frozen `launch` record gains no key. Replay derives the
     twin from a launch whose `pilot_rules` is true (`crates/fbx-journal/src/record.rs:569`,
     `:702-707`), whose rails are one rehearsal set, and whose four caps for BTC and USDT are at
     or under the two Money v0 caps, as V18.5 on branch q/s1b1 derives Money v0 from a mainnet
     launch. No plan 1zr rehearsal journal can be taken for a twin: it launches at plan 1zs's
     exact caps (`check_pilot_caps`, `crates/fbx-server/src/ledgers.rs:1642-1682`, held exact by
     `check_pilot_launch`, `:1684-1696`), whose BTC `deposit_day` of 180,000 sat is above
     50,000; and today's writer launches no pilot-rules journal at all (`writer.rs:323-328`,
     `:567-569`).
   - **The hot custody service refuses it.** The journal answer names it `"money_v0_rehearsal"`
     (G13), and the hot service refuses a manual launch (custody slice S6a0,
     `the_hot_service_refuses_a_manual_launch`). Before G13 lands, the twin's limits carry
     `deposit_day`, so custody's legacy guard already refuses it (custody spec 6, "Listener").
   - **Never evidence of a money launch.** A twin is not a mainnet journal and never holds real
     money. The preflight funds only a journal whose answer names `"money_v0"` (V2.7), and V3's
     approval names that journal's launch hash, never a twin's. A twin's rehearsal counts only
     as V2.11's rehearsal.

### V19. Signing recovery: the journaled unsigned transaction and fences

1. **The authorization record holds the complete unsigned transaction.** A signed copy exists
   nowhere outside the journal (D4 option A). The plan's inputs (Bitcoin) or nonce (Ethereum) are
   those of V14.7: every house output unspent at the finalized cut the plan is made at, with no
   coin selection (Bitcoin), or the house account's nonce at that cut, never a pending or locally
   counted nonce (Ethereum). For Bitcoin the record holds the complete unsigned
   transaction as the transaction id preimage: version, every input in serialization order
   (outpoint, empty scriptSig and sequence), every output in serialization order (amount and
   script), and the lock time. The transaction id is the double SHA-256 of those bytes with the
   witness stripped (`crates/fbx-journal/src/transaction.rs:103-179`, `:168-173`), so the version,
   field order and every field fix the transaction id before signing;
   the house wallet's shape requires version 2, sequence `0xfffffffd` and a lock time below
   500,000,000 (`transaction.rs:210-229`, `:286-339`). The house address is single-key P2WPKH
   (BIP84, native segwit; `custody.rs:1021-1024` accepts P2WPKH or P2TR, and the house wallet
   spends only P2WPKH, 001zs:274, :506-507; V9.3); every input is segwit (001zs:274), and the
   txid commits only to the non-witness bytes (001zs:319-324). The record also holds the fee and,
   for each input, its value read from the node's own view of the outpoint (V5.2), so the fee is
   the sum of those values less the sum of the output amounts; the parsed transaction carries
   neither (`transaction.rs:25-32`, `:103-179`). For USDT the record holds sender,
   nonce, gas limit, max fee, priority fee, chain id, `to`, value and data; the fields of
   `EthereumTransaction` (`transaction.rs:36-60`; 001zs:132-147).
2. **What the record holds today.** `attempt_authorized` holds `amount`, `attempt`, `destination`,
   `fence`, `id`, `inputs_or_nonce` (outpoints `txid` and `vout`, or a nonce) and `kind`
   (`custody_kinds/pilot.rs:157-173`, `:29-37`, `:88-96`); it holds no version, input or output
   order, output script or amount, fee, input values, locktime or sequence for Bitcoin, and no
   sender, gas limit, max fee, priority fee, chain id, `to`, value or data for USDT. That is gap
   G6; slice S1c signing recovery closes it with a record format amendment before launch.
3. **The device signs only the journaled unsigned transaction.** The device is asked to sign only
   what a journaled `attempt_authorized` holds, byte for byte. So for exchange operations while
   the journal is open every signature that can exist is for a journaled unsigned transaction, and
   recovery never needs signed bytes. After closing, the owner's own use of the device with
   Trezor Suite is outside these statements (V17.5, V21.3).
4. **Before a rail resumes after a restore or a crash.** Each authorized attempt without
   `withdrawal_prepared` is either signed again from the same journaled unsigned transaction and
   journaled as prepared, or fenced. Signing it again is an ordinary preparation, so the writer's
   60-minute age applies (1zs 2.4; `ledgers.rs:4183-4193`, `:4396-4402`); expiry is proved by the
   per-attempt high-water time (gap G10; slice S1c closes it). After that age the
   writer still authorizes a cancel (`ledgers.rs:4202-4215` refuses only a non-cancel) from every
   open state (`:1331-1338`), prepares it as a mainnet cancel (`:4132`, `:4154-4158`) and
   broadcasts it on a paused rail (`:4823-4825`). So an expired attempt, including one the device
   never signed and nothing broadcast, is fenced by an owner-commanded cancel on the same
   resource: on Bitcoin spending the same authorized outpoints with every output paying the house
   address and no change; on Ethereum at the same nonce, empty data to the house address (V10.2,
   V14.7).
   For an attempt that was never prepared this is the recovery cancel of V12.2. Once finalized,
   the cancel is a fence below. A fence uses finalized evidence (V6):
   - **Bitcoin:** a finalized transaction spends one of its inputs. The same transaction id as
     the journaled unsigned transaction means paid; another transaction id spending an input
     means dead (`ledgers.rs:4616-4625`, `:4658` fixes the txid and inputs). A finalized cancel
     spending an input is such another transaction; a `withdrawal_failed` record naming it as the
     spender fails the withdrawal and returns its hold (V12.2).
   - **USDT:** a finalized transaction from the house address at that nonce. Paid requires V8's
     receipt evidence (status 1, the expected `Transfer` log, matching balance change; V8.3) and
     `to`, value and data equal to the journaled unsigned transaction's. A receipt with status 0
     is a failed execution and dead: nothing is paid, the nonce is consumed, its gas comes from
     the ETH house, and custody journals `attempt_execution_failed` (`ledgers.rs:5515-5544`),
     which leaves the withdrawal `in_flight` or `ambiguous` with its hold. The withdrawal is then
     failed and returns its hold on the `withdrawal_failed` record whose proof names that failed
     execution (no fee added, `ledgers.rs:5624-5656`, `:6305-6338`; the proof relates,
     `:6140-6169`), and no new attempt of the same withdrawal follows (V12's one payment nonce).
     A finalized empty self-send from the house address at that nonce is dead
     (`ledgers.rs:4475-4498`, `:4450-4462`).
     A status 1 transaction whose evidence is missing, extra or inconsistent is uncertain, not
     paid, and is resolved only by 1m:342-348 and 1zzc (V8.4).
   An attempt that is neither paid nor dead (including no matching final transaction) blocks
   resume and every new withdrawal on that rail. The writer's recovery preparation records an
   outcome for a possibly broadcast attempt and is never broadcast (`ledgers.rs:4231-4237`,
   `:4302-4316`, `:4762-4764`, `:4809-4812`); it is not a fence for an attempt never signed.
   A restored or reopened withdrawal with live attempts at more than one nonce is fenced only
   under V12.8: one owner-commanded house cancel per live nonce, in ascending nonce order, on
   the paused rail, with mixed outcomes closing under V17.2 to V17.4. S1f makes the case
   unreachable on a Money v0 journal and its twin (V12.8).
5. **Watch from authorization.** The chain watch looks for the journaled transaction id (Bitcoin)
   or the house address and nonce (USDT) from the moment of authorization, not from
   `withdrawal_prepared`; the watch view carries every `attempt_authorized`, prepared or not
   (`001c:223`).
6. **Crash rehearsal.** A crash rehearsal at each boundary — before the device is asked; after it
   signed and before the record; after the record and before broadcast; after broadcast and
   before the first observation — each ends paid once or dead, never unknown. The rehearsal also
   repeats the first boundary with a crash longer than 60 minutes and shows the authorized cancel
   frees the rail. See the gate table.
7. **Fee cap stall.** An expired attempt (V19.4) whose cancel at the rail's cap (V12.2: the
   recovery cancel of a never-prepared attempt, a replacement cancel of a prepared one) cannot
   finalize because network fees are above the cap (F on Ethereum, V16.3; 5,000 sat on Bitcoin,
   V5.3) stays live and blocks every new withdrawal on that rail (V20.1). The exits, in order:
   - (a) **Wait.** Fees fall and the cancel finalizes, or the original finalizes where it was
     prepared and broadcast (a never-prepared attempt has no original to wait for). This stall
     is accepted and named; the hold stays.
   - (b) **One higher fee, by both operators.** Both operators approve one higher fee, above the
     rail's cap, for that one cancel, within the house address's fee-coin balance above the
     reserve V5.3 sets at the finalized cut. (A cancel at the rail's cap needs no approval and is
     governed by V5.3's cancel reserve, its own fee.) On Ethereum the approved `maxFeePerGas` is
     at most 10 × F and the cancel's whole fee, `21,000 × maxFeePerGas` wei (its gas limit of
     21,000, V10.2, times that fee), is at most the ETH above its attempt's reserve V5.3 sets:
     `90,000 × floor(0.8 × F) + 21,000 × F` wei for a send, `(90,000 + 21,000) × F` wei for a bump (the
     USDT amount is another asset and cannot pay gas); a per-gas fee within 10 × F whose whole
     fee exceeds that excess is refused. On Bitcoin the approved fee is at most 50,000 sat and at
     most the sat above the withdrawal's amount plus its attempt's reserve fee (4,000 sat for a
     send, 5,000 sat for a bump, V5.3). Where the house holds nothing in the fee coin above the
     reserve (for example the largest Bitcoin withdrawal V16.1 admits from the proposed 30,000
     sat house, 26,000 sat, where V5.3's reserve of amount plus 4,000 sat is the whole 30,000
     sat), (b) is unavailable and (a) or (c) applies. The approval requires an evidence file naming
     the withdrawal and attempt, the cancel, its fee and the house address's fee-coin balance,
     with two operator signatures over its digest, kept beside the journal and in the backup —
     the same evidence-and-two-signatures control as the reversal rule (V7.4, D5). The laptop
     client refuses a cancel whose fee is above the cap unless it carries this approval and
     checks it under V10.2's cancel list, including the whole-fee bound. This one cancel is the
     only exception to V12.6.
   - (c) **Close under V17.2.** The live attempt is listed in the owner's signed acknowledgement
     with its journaled unsigned transaction id (Bitcoin) or sender and nonce (USDT); the owner
     can then close.

### V20. One live withdrawal per rail

1. v0 allows one live withdrawal per rail. While any attempt on a rail is neither paid nor dead
   (V19.4), the daemon asks for no `attempt_authorized` of another withdrawal on that rail and the
   laptop client refuses one; a replacement of that attempt's own withdrawal follows V12.
2. The daemon and the laptop client enforce it, not the writer: the writer reserves outpoints and
   nonces, not the house balance. Its conflict check on an authorization is inside one withdrawal
   (`crates/fbx-server/src/ledgers.rs:2748-2766`, `resources_overlap` `:1318-1327`), and across
   withdrawals it refuses only a live reservation of the same outpoints or a nonce for the same
   sender (`ledgers.rs:2770-2772`, `:2847-2874`); it does not read the house balance
   (`ledgers.rs:2686-2789`), which the daemon checks at the finalized cut (V5.3).
3. Reconciliation checks afterwards that each rail has at most one open withdrawal and every
   live attempt is accounted for (V13).

### V21. Addresses the owner can always reach

1. Every address the journal uses (BTC deposit, BTC house, Ethereum deposit and Ethereum house) is
   derived on a standard path that Trezor Suite shows for the same passphrase wallet:
   - Bitcoin, BIP84 native segwit account `m/84'/0'/0'`: receive `m/84'/0'/0'/0/i`, with the house
     address at index 0 and the deposit address at index 1. Change pays the house address (V10.1),
     so no journal transaction pays a change-branch address `m/84'/0'/0'/1/i`.
   - Ethereum, standard account `m/44'/60'/0'/0/i`: the house address at index 0 and the deposit
     address at index 1.
   This agrees with V9.3's BIP84 descriptor wallet from the hidden wallet's account xpub (it
   imports the receive and change ranges without naming indices), V19.1's single-key P2WPKH house
   address (`custody.rs:1021-1024` accepts P2WPKH or P2TR), V9.4's and spec 1m:318-320's Ethereum
   `m/44'/60'/0'/0/<i>` with house index 0, the Ethereum index grammar of spec 1zr:97-98, and the
   test-journal fixture's Bitcoin deposit derivation `m/84h/1h/0h/0/1`, the testnet coin-type form
   of the same path (`check/fixtures/pilot_custody_smoke_answers.json:204-205`). No conflict. The
   plan does not claim Trezor Suite's display beyond those standard paths, and the Bitcoin house
   index 0 is not named by a line in this checkout; the gate below is the proof.
2. **Gate before funding.** On a second computer, Trezor Suite with the device and the passphrase
   shows each journal address (the BTC house and deposit addresses and the Ethereum house and
   deposit addresses) and the Ethereum account index in use (0 for the house, 1 for the deposit),
   compared character by character with the journal's; and in the dress rehearsal, on the real
   device with the supported Suite version and configuration, Suite completes a dust send of each
   relevant asset from each address: BTC from the BTC house address and from the BTC deposit
   address; USDT and a separate ETH send from the Ethereum house address and from the Ethereum
   deposit address. These six sends complete before real funding; no other Suite behaviour is
   claimed here. This gate has not yet been passed and stays the proof before real funding.
3. **Safety net, stated honestly.** If every exchange program is lost, the money is still
   reachable with the device, the passphrase, a compatible wallet program, access to both chains
   and fees — not with the device alone. The limits: Suite must show the Ethereum account index
   used, which V21.2's gate proves for the indexes in use (0 and 1); spending a particular
   Bitcoin output needs Suite's coin control; USDT at an address needs ETH at that address for
   gas, which the owner sends from any wallet after closing (V5.3, V17.5); and dust that costs
   more to move than it is worth may be left by the owner's choice and is listed in the final
   reconciliation (V17.3). V21.2's gate stays the proof and is not yet passed.

## 3. Deferred, and what brings each back (plan section 5)

| Deferred | Brought back by |
| --- | --- |
| Sweeps and gas top-ups (spec 3b; plan 1zr) | A second depositor, or a float that must be recycled |
| Automatic reorganisation handling and fee bumping | More than a few payments a day |
| A separate production AWS account | A second depositor, or holdings over US$500 |
| The remote verifier host with signed notes (1zzd decisions 4, 5 and 12, `001zzd:84-100`; 1zp 3.10) | Trading on a money journal, or holdings over US$500 |
| Kill switches (plan 1zt), `market_halt`, `certification_profile` | Trading on the next money journal |
| Provider custody (spec 3e) | Testers' money, or holdings over US$1,000 |
| Paging from outside AWS; a 7-day soak; phase 2 (1zs 3.5) | Before the stop rises to US$500 |

## 4. Open decisions and gaps

Gaps are places where an existing record kind or rule cannot express what the plan asks for.
None is closed by a new record kind here.

- **G1. Reversal authority.** `deposit_removed` and `withdrawal_reopened` are unsigned and posted
  under the lease (V7.8). The owner's decision is visible only as the two-key `rail_resumed`, which
  has no evidence field. D5 accepts this for v0 with V7.4's control: the reversal tool refuses
  without the evidence file of V7.2 and two operator signatures over its digest, kept beside the
  journal and in the backup. The records themselves still carry neither.
- **G2. Bitcoin house liquidity.** The writer cannot check that a Bitcoin input pays the house
  address (V5.2). Only the daemon, the laptop and reconciliation enforce it.
- **G3. Ethereum house liquidity.** No record carries the house balance an authorization relied on.
  The daemon checks it at the cut (V5.3); the writer cannot.
- **G4. Closed by removal.** The post-closing movements the earlier drafts kept outside the journal
  are removed with the post-close exit machinery (V17): after closing, the exchange's software
  sends nothing, and the owner's own transfers with Trezor Suite are outside this spec's rules. So
  no movement needs a record the journal cannot hold.
- **G5. Pause causes.** A changed ancestry pauses as `node` or `provider`; no cause says
  "reorganisation past finality" (`custody_kinds/pilot.rs:461-472`).
- **G6. Authorization terms.** Today's `attempt_authorized` holds only amount, attempt, destination,
  fence, id, inputs or nonce and kind, not the complete unsigned transaction, its version, input
  and output order, its fee or its input values (`custody_kinds/pilot.rs:157-173`; 1zs 2.3 item 4,
  `001zs:132-138`). V19 requires the complete unsigned transaction, the fee and each input's
  independently read value in the record; slice S1c signing recovery closes this with a record
  format amendment before launch.
- **G7. Closed journal.** No closed state exists in today's code: `rail_closing` stops orders,
  credits and address display only, and the writer leaves withdrawal requests and preparations
  open (`ledgers.rs:1764-1812`, `:6621-6625`, `:9721-9781`). The outside control after the final
  snapshot (V17.3, V17.4) is the journal volume made read-only and the launch hash listed as
  closed in the runbook.
- **G8. Reconciliation view at a journal position.** V13's reconciliation at one journal position
  W and one finalized cut H needs the journal's balances and attempts as of W. Today `cut` returns
  W (the head position) and `owed` per asset only (`Cut`, `ledgers.rs:194-203`;
  `writer.rs:2806-2816`; `internal.rs:626-643`; `crates/fbx-api/src/service.rs:1294-1302`), and
  `watch` returns dispositions and withdrawals at the current head with no balances as of a
  position (`Watch`, `ledgers.rs:633-638`; `watch`, `ledgers.rs:6392-6430`; `internal.rs:939-953`),
  as `withdrawals` and `rail_state` do at the head (`writer.rs:2584-2595` through `views`,
  `ledgers.rs:6432-6440`; `rail_state`, `ledgers.rs:2089-2110`, `:597-609`; `internal.rs:955-969`,
  `:1007-1021`). `reconcile_check` requires the reconciliation's cut to equal the outstanding
  pair's W (`ledgers.rs:7050-7079`). No custody read returns the journal's balances (account
  balances, holds, suspense, house, fees) as of a position or its attempts and deposits as of a
  position: the custody routes (`internal.rs:132-167`, the full table including writes) read
  `watch`, `withdrawals` and `rail_state` at the head only, and the only house balance read,
  `limits_usage`, is on the operator router at the head (`internal.rs:194`, `:1306-1327`;
  `ledgers.rs:614-629`). Slice S1d (new, positioned reconciliation view) closes this; gate 13's
  clean reconciliation (V2.9) needs it.
- **G9. Closing write fence.** After the fence the writer admits nothing new except the final
  reconciliation (V17.3), which is taken at the fence's position, and the last admitted position
  before it is recorded durably, so a restore between the fence and the final reconciliation knows
  where the journal ended. Today `rail_closing` is a record (`custody_kinds/pilot.rs:213-221`;
  `ledgers.rs:3007-3009`) that cannot be set twice (`ledgers.rs:3042-3047`), and no record lifts
  it (`ledgers.rs:3048-3050`); it stops orders (`ledgers.rs:1799-1813`), credits (`:1764-1773`)
  and address display (`:6621-6625`) only, and withdrawal requests (`request_check`, `:3885-3944`)
  and preparations (`prepare_check`, `:4118-4167`) do not consult it (the test at `:9721-9782`
  shows both pass). No fence refuses every new record or records the last admitted position:
  `commit` appends any transaction's records (`writer.rs:3036-3047`, `db.append` at `:3042`)
  with no closing check. Slice S1e (new, closing write fence) closes this; the final
  reconciliation (V17.3) and a restore between the fence and it need it.
- **G10. Per-attempt high-water time.** The newest journal time at which an attempt was known
  live, needed so expiry can be proved from the custody side after a restart. Today the writer
  keeps each authorization's `time` and high-water `time_high` in `auth_times` (`ledgers.rs:72-74`),
  set at authorization (`ledgers.rs:2787`) and advanced by `inventory_tick` on each record time
  for an open withdrawal's unprepared send or bump (`ledgers.rs:1967-2000`; `book.rs:704-708`;
  `writer.rs:3043-3044`); the encoding-4 snapshot carries it (`state4.rs:421-426`, `:742-757`,
  `:993-1044`), replay rebuilds it from record times (`replay.rs:360-365`) and restore checks it
  against them (`history.rs:669-689`). Expiry compares it with `last_record_time`
  (`ledgers.rs:4124-4127`, `:4174-4193`). So it already survives a restart; what is missing is
  exposure: it is not journaled with the attempt or returned by `watch` (`AuthorizationView`,
  `ledgers.rs:849-868`; `authorizations_json` has no time,
  `crates/fbx-api/src/internal_protocol.rs:2334-2352`).
  An idle paused journal writes no record time by itself: a reconciliation is admitted regardless
  of a pause (`book.rs:1085-1093`, `:1118-1137`; `crates/fbx-api/src/service.rs:1309-1336`) and a
  cancel is pause-exempt (`ledgers.rs:2713-2715`, `:4132-4140`, `:4823-4827`), so either write
  advances journal time there. Slice S1c (G6 and per-attempt high-water) closes the exposure
  before launch.
- **How slice S1c is cut.** In three: the record body (queue slice s1c1, G6); the watch times and
  the reconciliation answer's time (s1c2, G10); then watch carrying the complete terms and the
  check at preparation (s1c3).
- **G11. One payment resource at the writer.** V12.2 gives a withdrawal one payment nonce (USDT)
  or one input set (Bitcoin) for its whole life. Today the writer admits a later `send` at a
  higher nonce after a USDT failed execution (`ledgers.rs:2753-2757`, `:2773-2782`; the
  withdrawal is `in_flight` or `ambiguous`, `:5515-5527`) and on Bitcoin lets a later attempt
  overlap every earlier authorization rather than require the same set (`ledgers.rs:2749-2752`,
  `resources_overlap` `:1318-1327`). Until slice S1f (new, writer one payment resource) closes
  this before any real funding, the daemon and the laptop client enforce the rules from the
  daemon's plan, which is not independent of the daemon (V11.6); the launch preflight refuses to
  fund while S1f is not in force (V2.13). Slice S1f has the writer refuse any authorization of a
  withdrawal at a nonce or input set other than its first authorization's. It carries no
  exception for V12.8's cancels: on a journal it governs no withdrawal can reach a second nonce
  (V12.8, "S1f's rule and this case").
- **G12. Plan inputs at the finalized cut.** V14.7 makes a lost attempt harmless by construction:
  Bitcoin spends every house output unspent at the finalized cut the plan is made at, with no
  coin selection, and Ethereum uses the house account's nonce at that cut, never a pending or
  locally counted nonce. Today the daemon builds the plan at the finalized view (V5.2, V5.3) and
  the laptop client checks it (V11.3, V11.6). The writer cannot check that the authorized
  outpoints are every unspent house output or that the nonce is the house account's nonce at a
  finalized cut: `attempt_authorized` carries only outpoints or a nonce
  (`custody_kinds/pilot.rs:157-173`), the writer holds no set of the house's unspent outputs or
  the house account's nonce and does not read the house balance (`ledgers.rs:2686-2789`; V20.2),
  and `bitcoin_terms` and `ethereum_terms` compare only with the authorized outpoints or nonce
  (`ledgers.rs:4616-4659`, `:4463-4502`). Slice S1g (new, plan inputs at the finalized cut)
  closes this before real funding.
- **G13. Journal and address reads (custody's old H10).** Custody slices S6b, S6f0, S6f1 and
  S7a wait for two reads (custody spec 6 on branch q/cs7, section 4, "Exchange prerequisites"),
  and no exchange slice builds them.
  - *An explicit classification.* `GET /internal/v1/journal` (`crates/fbx-api/src/internal.rs:147`,
    `:971-985`) answers `launch`, `limits`, `mainnet`, `markets` and `rails` only (`journal_answer`,
    `crates/fbx-api/src/internal_protocol.rs:2046-2069`, filled from the writer at
    `crates/fbx-api/src/http.rs:4149-4162`). So a reader infers the profile from the limits
    (custody spec 6, D9 to D12, "Listener"). Slice S1h adds two fields. `pilot_rules` is
    `Custody::is_pilot_rules` (`crates/fbx-journal/src/custody.rs:650-652`), and false on a
    journal without terms. `profile` names exactly one of five: `"test"` (no pilot rules),
    `"rehearsal"` (a plan 1zr rehearsal journal, `custody.rs:641-645`), `"mainnet"` (pilot rules
    on the mainnet rails outside Money v0), `"money_v0"` (V18.1, V18.5) and
    `"money_v0_rehearsal"` (the rehearsal twin, V18.6). The fields agree with `mainnet`:
    `profile` is `"mainnet"` or `"money_v0"` exactly when `mainnet` is true, and `pilot_rules`
    is false exactly when `profile` is `"test"`.
  - *The address bindings.* The watch answer has no address inventory (`watch_answer`,
    `internal_protocol.rs:2360-2384`), and no custody route reads the bindings (the custody
    routes, `internal.rs:132-167`). The writer holds them: each deposit binding by rail and
    account, with its address and journal position (`bindings`,
    `crates/fbx-server/src/ledgers.rs:63`, set by `bind`, `:6643-6655`), and each house binding
    by rail and address, with its position (`houses`, `ledgers.rs:65`, set by
    `add_house_address`, `:6684-6689`). Neither map loses an entry: the only writes are those
    two inserts and a restore's copy (`crates/fbx-server/src/ledgers/history.rs:630-632`).
    Slice S1h adds `GET /internal/v1/bindings` to the custody router. It answers `at`, the head
    position it read, then `houses` (rail, address, position) and `deposits` (rail, account,
    address, position), sorted by rail and then by address or account. A binding is in force at
    a position W exactly when its own position is at or before W, so the custody side can read
    the answer at W once S1d fixes W (G8). The state keeps no index for a binding, so the answer
    carries none; the reader compares each address with the fixed derivations (V21.1, G14).
  - *Additive for an old reader.* The custody decoder of the journal answer refuses no unknown
    top-level field (`JournalAnswer`, fbx-custody main 3f6189a
    `crates/fbx-custody-service/src/lib.rs:612-621`), but it refuses an unknown field inside a
    limit (`AssetLimits`, `:559-561`). So both new fields are top-level, and `limits` keeps its
    shape. The bindings read is a new route, which an old reader never calls.
  - *Missing data on the money path.* The custody money daemon refuses a journal answer without
    `profile` or `pilot_rules`, or with either disagreeing with `mainnet`, and it shows, credits
    and plans for no address the bindings answer does not hold. Until S1h lands it keeps
    custody's legacy guard (custody spec 6, "Listener").
  Slice S1h (new, journal and address reads) closes this before any custody binding.
- **G14. Operator binding check (custody's old H11).** V9.3, V9.4 and V21.1 fix the paths:
  Bitcoin `m/84'/0'/0'/0/0` for the house and `m/84'/0'/0'/0/1` for the deposit; Ethereum
  `m/44'/60'/0'/0/0` for the house and `m/44'/60'/0'/0/1` for the deposit. Custody spec 6 D1 to
  D3 and D13 require both operators to check a binding's fixed path before it is signed. Today
  nothing checks it. The writer checks only an index's form: an Ethereum house address has index
  0 and a Bitcoin one none (`ledgers.rs:2302-2313`), and an Ethereum deposit address takes the
  network's next index from 1 (`ledgers.rs:2571-2585`). `fbx-operator` sets those indexes
  (`crates/fbx-operator/src/lib.rs:392-434`) and signs any address it is given (`draft`,
  `:319-390`; `sign`, `:594-617`). The signed bindings are two:
  - `house_address`: the tool drafts and signs it, and submits it to
    `POST /operator/v1/pilot/house_address` (`crates/fbx-api/src/internal.rs:189`, `:1271-1276`,
    through `pilot_record`, `:1219-1241`; the tool's route, `lib.rs:960-967`).
  - `deposit_address`: the tool drafts and signs it for the seat's account and keeps the signed
    file (`lib.rs:960-967`); the custody client delivers it by `POST /internal/v1/address` with
    `index`, `nonce` and `operators` (`internal.rs:258-269`, `signed_address` `:288-333`).
  Slice S1i (new, operator binding check) has `fbx-operator sign` refuse a `house_address` or
  `deposit_address` unless its address is the one derived at its fixed path from a ceremony xpub
  the operator imported himself:
  - **Bitcoin.** The account xpub at `m/84'/0'/0'` (depth 3) gives the receive key `0/0` for the
    house and `0/1` for the deposit, as a P2WPKH address (V19.1, V21.1). On a rehearsal rail the
    coin type is `1'`: `m/84'/1'/0'` (V21.1).
  - **Ethereum.** The xpub at `m/44'/60'/0'/0` (depth 4) gives key `0` for the house and `1` for
    the deposit. The address is the last 20 bytes of the Keccak-256 of the uncompressed key, as
    the journal crate already computes a signer's (`crates/fbx-journal/src/transaction.rs:397-418`).
    The same path serves Sepolia and anvil (custody spec 6, D1 to D3).
  - **Index and rail.** The binding's `index` is the fixed one: 0 for a house address and 1 for a
    deposit address on Ethereum, null on Bitcoin. Only `BTC/bitcoin` and `USDT/ethereum` take a
    deposit binding; the tool refuses one on `ETH/ethereum`, the gas rail (custody spec 6, D1 to
    D3 table; V4.5). Addresses compare in the rail's canonical form
    (`canonical_address_with_tokens`, as the writer calls it at `ledgers.rs:1707-1715`).
  - **Where the xpub comes from.** At the ceremony each operator takes the two xpubs from the
    device himself, with the passphrase typed on the device (V9.2), into his own packet (custody
    spec 6, D13). He passes that file to `sign` with `--xpubs F`. The tool never takes an xpub
    from the journal, the daemon or the other operator.
  - **Public material only.** The file holds two extended public keys and nothing else. The tool
    refuses a private key (`xprv`, `tprv`) and a key at another depth. It takes `xpub` for every
    Ethereum rail (mainnet, Sepolia and anvil), `xpub` for a Bitcoin mainnet rail and `tpub` for
    a Bitcoin test rail, and refuses any other version. Ethereum has no test version bytes: the
    device's Ethereum public-key call returns its key in the Bitcoin `xpub` format on every chain
    (trezor-firmware `core/src/apps/ethereum/get_public_key.py`, "we use the Bitcoin format for
    Ethereum xpubs", read on its main branch 2026-12-27), and custody serialises the same key
    with Bitcoin mainnet version bytes (`Xpriv::new_master(bitcoin::Network::Bitcoin, ..)`,
    fbx-custody main 3f6189a `crates/fbx-custody-ethereum/src/lib.rs:344`). HWI 3.2.0 sets the
    testnet version on a Bitcoin key exported with a test chain (`hwilib/devices/trezor.py`,
    `get_pubkey_at_path`, `ExtendedKey.TESTNET_PUBLIC`). The version is a form check only; the
    path and the address comparison are the binding check. No seed, private key or passphrase
    reaches the tool.
  - **The export per rail.** `xpub` at `m/84'/0'/0'`: HWI 3.2.0 `getxpub m/84h/0h/0h`.
    `tpub` at `m/84'/1'/0'`: the same with `--chain test`. Ethereum `xpub` at `m/44'/60'/0'/0`
    on every Ethereum rail: `trezorctl ethereum get-public-node -n "m/44'/60'/0'/0"` from
    trezorlib 0.20.2 (the `xpub` of its answer). A spike runs these three on the emulator with
    the spike's seed and passphrase and pins each answer before S1i is briefed; S1i's proofs use
    those strings, not synthetic keys.
  - **What the operator sees.** `show` and the confirmation before signing state the path, the
    index and the derived address (`describe`, `lib.rs:651-746`), so each operator compares them
    with the device (custody spec 6, D13).
  Build or buy for the derivation: section 6.
- **D1 (owner decision).** Approve this amendment, naming the launch hash (V3).
- **D2 (owner decision).** The caps and the stop (V15); recommended as proposed.
- **D3 (owner decision).** The funding amounts, the BTC split and F (V16); recommended as proposed.
- **D4 (decided: option A).** No signed copy is kept outside the journal: 1m:47-48 and 1zs 2.3
  item 3 keep that rule. During exchange operations while the journal is open, the device signs
  only what a journaled `attempt_authorized` holds, byte for byte, and the signature is held in
  memory only until broadcast with no copy kept (V19.3). So every such signature is for a
  journaled unsigned transaction, and recovery never needs signed bytes (V19). The owner's own
  use of the device after closing is outside this (V17.5, V21.3). Option B is refused.
- **D5 (decided: accept G1 for v0).** G1 stays; V7.2 and V7.4 add the control: the reversal tool
  refuses without an evidence file and two operator signatures over its digest, kept beside the
  journal and in the backup. A later format may sign reversals.
- **D6 (owner decision).** The `active_at` delay, at least 24 hours (1m:138).
- **D7 (owner decision).** Whether counsel's advice (old G21) still applies.
- **D8 (owner decision).** A "go" for each transfer (V3).
- **D9 (owner decision).** "After closing I move the leftovers myself with Trezor Suite" (V17.5),
  with what V21.3 names he needs: the device, the passphrase, a compatible wallet program, access
  to both chains and fees.
- **D10 (decided in round 8; overseer to confirm).** The rehearsal twin (V18.6): the dress,
  closing and crash rehearsals run on a journal with Money v0's rules on one rehearsal rail set,
  declared by its own terms key. Without it no journal exists to rehearse on.
- **D11 (decided by the overseer in round 8; the reach ruling is for the overseer to confirm).**
  Custody's multi-nonce cancel exception is adopted as custody spec 6 states it (V12.8, V11.5,
  V19.4): the next cancel proceeds once the current nonce has final evidence, and accounting
  follows once every nonce is decided. Round 8 found that S1f makes it unreachable on a Money v0
  journal and its twin, so S1f carries no exception for it. The round 8 review ruled on reach:
  the money release launches no other journal custody's manual path serves, so the gate keeps
  only S1f's two proofs, and custody spec 6 retires S9g1, S9g2, S10f4 and its section 5
  mixed-nonce rehearsal for Money v0.
- **D12 (decided in round 8; overseer to confirm).** The fee caps (V15.4): custody alone
  enforces F and the 5,000 sat Bitcoin cap, read from the custody settings file; the preflight
  reads the same file. Option (a), the writer checking both as launch terms, is refused: a
  terms-file key does not reach replay (V18.5), and the Bitcoin fee rests on input values the
  daemon reads. Slices s1b2a and s2a1 read this answer.
- **D13 (decided in round 8; overseer to confirm).** The closing acknowledgement (V17.6): the
  owner writes it, both operator keys sign it through `fbx-operator`, it is kept with the
  closing evidence, it names W and the cuts, and the custody closing code checks it at W, before
  either operator signs the final inventory digest. Slice S1j builds the
  signing command; custody row S10e builds the check and five of V17(b)'s proofs.

## 5. Gates: each rule and its proof

Tests come first, named by outcome, and each fails without its code. These are the proofs that
will exist; none exists yet unless the row says so. The names are planned. Each check family gets
one README Verify row when it is built, in the existing form (what, command, expected).

| Rule | Proof (planned) | Plan gate |
| --- | --- | --- |
| V1 | `a_money_journal_with_a_test_rail_is_refused`; `a_money_journal_launch_with_certification_profile_is_refused` (exists as a refusal: `record.rs:669-674`); `an_order_by_the_one_account_never_fills` | 2, 3 |
| V2 | `the_money_preflight_refuses_the_faucet`, `_an_invite`, `_the_bot`, `_a_second_enrolment`, `_unnarrowed_caps`, `_funding_priced_over_the_stop`, `_an_unpriced_funding`, `_a_stale_or_behind_verified_run`, `_without_both_rehearsals_passed`, `_without_the_owners_go_for_that_transfer`, `_without_the_writer_one_payment_resource_rule` | 2 |
| V3 | `the_money_preflight_requires_the_owners_approval`; `the_money_preflight_refuses_a_transfer_without_its_own_go`; `the_money_preflight_refuses_a_journal_that_is_not_money_v0` (a rehearsal twin with an approval naming its launch hash is refused) | 2 |
| V4 | `a_sweep_or_top_up_on_the_money_journal_is_refused_by_the_daemon`; `a_house_receipt_is_house_funded` | 6 |
| V5 | `a_withdrawal_waits_while_the_house_address_is_short`; `a_bitcoin_input_not_paying_the_house_is_refused_by_the_client`; `the_client_reads_a_btc_inputs_value_and_script_from_the_node_not_the_psbt` | 5, 6 |
| V5.3, V11.3, V12.1 (send fee headroom) | `the_daemon_asks_for_no_send_above_the_eighty_percent_fee_headroom`; `the_client_refuses_a_usdt_send_at_0_8_f_plus_one_wei`; `the_client_refuses_a_bitcoin_send_at_4_001_sat`; `a_send_at_eighty_percent_of_the_cap_and_a_replacement_at_the_cap_are_accepted` | 5, 6 |
| V6 | `a_credit_waits_for_six_confirmations`; `a_credit_waits_for_the_finalized_cut`; `a_changed_hash_at_a_credited_height_pauses_the_rail`; `provider_disagreement_pauses_the_rail` | 6, 9 |
| V7 | `a_reversal_after_a_lost_block_takes_back_the_credit_into_debt`; `a_lost_completion_is_reopened_and_the_hold_returns`; `the_rail_resumes_only_after_a_clean_reconciliation_and_two_keys`; `a_reversal_naming_a_still_canonical_credit_is_refused`; `a_reversal_with_one_signature_is_refused` | 6 |
| V8 | `a_usdt_transfer_with_a_fee_switched_on_is_not_counted`; `_paused_token_`; `_odd_logs_`; `_balance_change_mismatch_`; `_providers_disagree_` (anvil, then Sepolia) | 7 |
| V8.5 (deposit discovery) | `deposit_discovery_asks_both_providers_for_usdt_transfer_logs`; `deposit_discovery_logs_that_differ_pause_the_rail_and_credit_nothing` | 7 |
| V9 | `the_client_refuses_a_host_passphrase`; `the_backend_refuses_a_wallet_with_private_keys` | 5, 11 |
| V10 | The five Bitcoin tamper cases and the four USDT tamper cases of the spike, each refused before broadcast, on the emulator through the real-device client class; `a_usdt_cancel_with_other_to_value_data_nonce_or_gas_is_refused_before_broadcast`; `a_bitcoin_payment_with_a_fee_not_matching_the_nodes_input_values_is_refused` | 5, 6 |
| V11 | `the_client_refuses_a_destination_not_on_its_list`; `the_client_refuses_change_not_to_its_derived_house`; `the_client_refuses_a_replacement_not_conflicting_with_every_live_attempt`; `the_client_accepts_a_cancels_derived_house_destination_on_both_rails` | 5, 6 |
| V12 | `no_bump_is_made_without_the_owners_command`; `a_replacement_waits_for_the_original_in_the_verified_run`; `both_attempts_are_watched_until_one_is_final`; `the_hold_stays_until_final_evidence_names_the_winner`; `two_replacements_race_exactly_one_finalizes_and_the_others_are_fenced` | 6, 9, 10 |
| V11.3, V12.2 (one payment nonce) | `the_daemon_asks_for_no_second_payment_authorization_after_a_usdt_failed_execution`; `the_client_refuses_a_send_at_a_higher_nonce_after_a_usdt_failed_execution`; `the_daemon_and_client_refuse_a_bitcoin_attempt_spending_other_inputs` | 6, 9 |
| V12, V19 (recovery cancel) | `a_recovery_cancel_of_an_expired_unprepared_attempt_is_exempt_from_the_original_prepared_rule`; crash before the device is asked, wait past expiry, cancel, the rail resumes | 12 |
| V12.6, V19.7 (fee cap stall) | Rehearsal with network fees held above the rail's cap on each rail: wait until fees fall and the cancel finalizes, or the original finalizes where it was prepared and broadcast; with a live withdrawal that leaves the house address's fee-coin balance above V5.3's reserve, both operators' evidence file and two signatures approve one higher fee for that one cancel at most ten times the cap and with the whole fee within that balance above the reserve (on Ethereum, `maxFeePerGas` at most 10 × F and `21,000 × maxFeePerGas` at most the ETH above its attempt's reserve: `90,000 × floor(0.8 × F) + 21,000 × F` for a send, `(90,000 + 21,000) × F` for a bump; the boundary: an excess exactly equal to `21,000 × maxFeePerGas` is accepted and one wei less is refused, even when `maxFeePerGas` is within 10 × F), the laptop accepts it and it finalizes; closing under V17.2 lists the live attempt with its journaled unsigned transaction id or sender and nonce; a cancel above the cap without both operator signatures, or above the ceiling or whose whole fee exceeds the house address's fee-coin balance above the reserve, is refused before broadcast; where the reserve equals the whole fee-coin balance (the largest Bitcoin withdrawal at V16.1's proposed funding), the laptop refuses any fee above the cap and (a) or (c) applies | 12, 14 |
| V13 | `a_planted_shortage_pauses_and_pages`; `a_planted_surplus_pauses_and_pages`; `an_in_flight_payment_is_no_difference` | 8 |
| V13.5 (unjournaled spend) | `an_unjournaled_spend_of_a_house_or_deposit_output_stops_its_rail` (tests the daemon's detection and pause request, the writer's refusal of a new non-cancel authorization while paused, the laptop client's refusal of a non-cancel plan given the daemon's pause state and its acceptance of a cancel; not a writer refusal of `rail_resumed`); `the_exit_from_an_unjournaled_spend_is_closing_under_v17` | 8, 14 |
| V14 | The recovery rehearsal on the money stack: every exposed address, authorization and signed transaction recovered and fenced under V19 before resume; the recovery device signs from seed and passphrase; a Bitcoin plan spends every house output unspent at its finalized cut and an Ethereum plan uses the house account's nonce at its finalized cut, so an attempt lost by a restore is harmless (V14.7) | 12 |
| V15 | `the_money_limits_are_50000_sat_and_20000000_micro_usdt` | 3 |
| V16 | `the_money_preflight_refuses_when_f_passes_the_gas_budget`; `the_money_preflight_refuses_a_bitcoin_fee_cap_above_5000_sat`; `the_money_preflight_refuses_a_custody_settings_file_without_either_fee_cap`; `a_house_funding_in_flight_blocks_the_next_after_a_restart` | 2, 13 |
| V17 | Closing rehearsed on testnet4 and Sepolia: before closing the owner withdraws his whole balance through the normal path, except a remainder the house cannot pay or that is below the withdrawal minimum, or a balance blocked by a live attempt on its rail (V20.1), which V17.2's acknowledgement covers; an unattempted withdrawal request and its hold are released by the owner's cancel route; closing is allowed when every amount owed to the customer in V13's sense (balance, holds, suspense, debt) is zero and every request is completed, failed or cancelled and every attempt paid or dead, or when each remaining item is listed with its amount and identifier in the owner's signed acknowledgement; the exchange's own accounts (the fee account and the house) are not claims of a customer, need not be zero at closing, and their balances at the cut are listed in the final reconciliation and belong to the owner; while the node or the independent source for either chain is unavailable, closing waits: every rail paused, nothing new authorized, the journal open until the evidence can be produced; final reconciliation lists every address the journal used, every watch-only address with its balance on chain, the exchange's own account balances and the same items, and both operators sign its digest; every rail paused; closed volume read-only and launch hash listed closed; after closing the exchange's software sends nothing | 14 |
| V17(b) | `a_closing_with_nothing_owed_needs_no_acknowledgement`; `a_closing_with_a_remaining_balance_suspense_or_debt_needs_the_owners_signed_acknowledgement_listing_its_amount_and_identifier`; `a_closing_with_a_balance_blocked_by_a_live_attempt_needs_the_owners_signed_acknowledgement_listing_its_amount_and_identifier`; `a_closing_with_an_open_request_or_live_attempt_needs_the_owners_signed_acknowledgement_listing_its_identifier`; `the_cancel_route_releases_an_unattempted_request_and_its_hold_and_refuses_one_with_an_authorization`; `the_final_reconciliation_lists_the_acknowledged_items`. Built by: the cancel-route proof, queue slice s1v7; the other five, custody row S10e (V17.6) | 14 |
| V17.6 (slice S1j closing acknowledgement) | `the_operator_tool_signs_a_closing_acknowledgement_for_one_launch_generation_position_and_cuts` (a file whose W or a cut is changed after signing fails `verify`); `the_operator_tool_refuses_an_acknowledgement_item_without_its_amount_or_identifier`; `the_operator_tool_refuses_unsorted_or_repeated_acknowledgement_items`; `the_operator_tool_refuses_an_acknowledgement_without_its_position_or_cuts`. Custody row S10e: `a_closing_acknowledgement_with_one_signature_or_for_another_launch_is_refused`; `a_closing_acknowledgement_for_another_position_or_cut_is_refused`; `the_acknowledgement_is_checked_after_w_and_before_the_inventory_is_signed` (a request admitted just before the fence and a listed attempt that completes during the drain: an acknowledgement whose items omit that request or keep that attempt is refused at W, neither operator is asked to sign the inventory, and a new acknowledgement at the same W and cuts is taken) | 14 |
| G8 (slice S1d positioned reconciliation view) | The custody service reads the journal's balances and attempts at the cut's position W; a record committed after W does not change the view at W; 24 h of clean reconciliation on the zero-funded journal passes | 8, 13 |
| G9 (slice S1e closing write fence) | After the closing write fence the writer admits no new record on any rail except the final reconciliation at the fence's position, and its last admitted position is recorded durably; a restore made after the fence and before the final reconciliation reads that position and reconciles at it | 14 |
| G10 (slice S1c per-attempt high-water time) | The per-attempt high-water time is returned for the attempt by `watch` (it already survives a restart: `state4.rs:1031-1032`, `:757`; `replay.rs:363-365`) and stops moving once the attempt is prepared; a reconciliation record (admitted on a pause) or a pause-exempt cancel advances journal time and expiry on an idle, paused journal | 12, 14 |
| G11 (slice S1f writer one payment resource) | `the_writer_refuses_a_bitcoin_attempt_whose_inputs_overlap_the_first_but_are_not_the_same_set` (today's writer admits it: the Bitcoin branch requires only `resources_overlap` with every earlier authorization, `ledgers.rs:2749-2752`, which is any shared outpoint, `:1318-1327`); `the_writer_refuses_a_send_at_a_higher_nonce_after_a_usdt_failed_execution` (today's writer admits it: a `send` needs no live attempt and no overlap with earlier attempts, `ledgers.rs:2753-2757`, and a failed execution kills the attempt while the withdrawal stays `in_flight`, `:5370-5378`, `:5525-5527`, so a higher nonce passes `:2773-2782`); `the_writer_refuses_an_ethereum_send_at_another_nonce_once_no_attempt_is_live` (today's writer admits it: `ledgers.rs:2753-2757`, `:2773-2782`) | 2, 6, 9 |
| V11.5, V12.8, V19.4 (multi-nonce cancel exception) | On a Money v0 journal (slice S1f): `reopening_a_money_withdrawal_revives_only_its_one_nonce` (after a USDT failed execution and after a `not_paid` resolution, a send at another nonce is refused and a reopening leaves live attempts at the first nonce only); `a_cancel_at_the_first_nonce_is_accepted_on_a_paused_rail` (control). No other proof is a gate: no journal on the money release reaches two live nonces, so custody's S9g1, S9g2 and S10f4 proofs are retired for Money v0 (V12.8) | 6, 9 |
| G12 (slice S1g plan inputs at the finalized cut) | A Bitcoin plan spends every house output unspent at its finalized cut, no coin selection; an Ethereum plan uses the house account's nonce at its finalized cut, never a pending or locally counted nonce; the daemon and the laptop client refuse a plan from another cut, and the writer refuses an authorization whose inputs or nonce are not at the finalized cut | 2, 5, 6 |
| G13 (slice S1h journal and address reads) | `the_journal_answer_names_each_profile_and_pilot_rules` (one journal of each of the five profiles; both fields agree with `mainnet`); `the_journal_answer_adds_only_top_level_fields` (each limit keeps exactly its keys); `the_bindings_read_answers_each_house_and_deposit_binding_with_its_account_and_position`; `a_binding_after_w_is_not_in_force_at_w`; `a_four_key_rehearsal_launch_is_refused`, when it is checked and when it is replayed (the rehearsal twin of `crates/fbx-server/src/ledgers/tests/deposit_day.rs:641`; today's writer already refuses it, `ledgers.rs:1642-1646`, `:1684-1696`, so it is a control that pins custody's fallback premise, and its wrong build lets a rehearsal journal launch without `deposit_day`); `the_money_daemon_refuses_a_journal_answer_without_its_profile` (custody slice S6f0, the refusal of missing data on the money path) | 2, 6 |
| G14 (slice S1i operator binding check) | `the_operator_tool_signs_a_binding_derived_at_its_fixed_path` (the BTC house and deposit, the Ethereum house on both Ethereum rails and the USDT deposit, on mainnet and on a rehearsal set); `the_operator_tool_signs_ethereum_bindings_from_the_xpub_the_pinned_trezorlib_returns_on_each_ethereum_rail` (the emulator's pinned `xpub` string for `m/44'/60'/0'/0`, unchanged, on the mainnet, Sepolia and anvil rails); `the_operator_tool_signs_bitcoin_test_bindings_from_the_tpub_the_pinned_hwi_returns` (the pinned `--chain test` string); `the_operator_tool_refuses_a_tpub_for_an_ethereum_rail_and_an_xpub_for_a_bitcoin_test_rail`; `the_operator_tool_refuses_a_binding_not_derived_at_its_fixed_path` (another index, another account, another coin type, an address from another xpub); `the_operator_tool_refuses_an_eth_deposit_binding`; `the_operator_tool_refuses_a_private_or_wrong_depth_extended_key`; `the_operator_tool_refuses_to_sign_a_binding_without_imported_xpubs`; `the_operator_tool_shows_the_path_and_derived_address_before_signing` | 5, 11 |
| V18 (slice S1b launch path) | Launch, stop, restart and replay from the resulting journal on the real host image; refusals: a server-side key is configured, a cap is above the limit, a testnet rail is mixed in, an upgrade cannot add a mainnet rail. Files S1b changes: `crates/fbx-journal/src/launch_terms.rs` (new; today `crates/fbx-journal/src/custody.rs:797-831`), `crates/fbx-api/src/launch_terms.rs:110-130`, `crates/fbx-server/src/writer.rs:314-328`, `crates/fbx-server/src/ledgers.rs:1642-1695`, `crates/fbx-operator/src/main.rs:9-16` (launch command; spec 1p section 16 item 1, `001p:370`, unbuilt), `deploy/aws/launch-terms.sh:15-28`, and `check/pilot_prelaunch.py` (1p section 9, `001p:218`, `:356`) | 2, 3 |
| V18.6 (slice S1b part 3 rehearsal twin) | `a_money_rehearsal_launch_is_taken_on_each_rehearsal_set`; `a_money_rehearsal_launch_with_a_mainnet_rail_is_refused`; `a_money_rehearsal_launch_mixing_the_two_rehearsal_sets_is_refused`; `a_money_rehearsal_cap_one_unit_above_the_money_limit_is_refused` (per cap and asset; at the limit it is taken); `terms_with_both_money_keys_are_refused`; `a_money_rehearsal_journal_refuses_a_second_enrolment_and_a_raised_limit`; `replay_derives_the_money_rehearsal_profile_from_the_launch_record`, also after a snapshot and restore; `a_plan_1zr_rehearsal_journal_at_the_exact_caps_replays_unchanged` (control: it is never taken for a twin); `the_journal_answer_names_a_money_rehearsal_journal` (with G13); `the_hot_service_refuses_a_manual_launch` on a twin (custody slice S6a0) | 11, 12 |
| V19 | Crash rehearsal at each boundary: before the device is asked; after it signed and before the record; after the record and before broadcast; after broadcast and before the first observation; each ends paid once or dead, never unknown; an unresolved attempt blocks resume and new withdrawals; the authorization holds the complete unsigned transaction on both rails, with version, input and output order and lock time fixing the Bitcoin txid, and the fee and each input's value read from the node; a reverted USDT send matching `to`, value and data is dead, not paid; a USDT payment requires V8 receipt evidence; an expired unprepared attempt is fenced by an authorized cancel after the 60 minutes, and the crash rehearsal before the device is asked, past expiry, cancels and the rail resumes; the watch finds it from authorization | 5, 12 |
| V20 | A second live withdrawal authorization on a busy rail is refused by the daemon and the laptop client; reconciliation detects a rail with more than one live withdrawal or attempt | 6, 8 |
| V21 | Before funding (this gate has not yet been passed), on a second computer Trezor Suite with the device and passphrase shows each journal address (BTC house and deposit; Ethereum house and deposit) and the Ethereum account index in use (0 and 1), compared character by character with the journal's; in the dress rehearsal on the real device and supported Suite configuration Suite completes a dust send of BTC from the BTC house address and from the BTC deposit address, of USDT from the Ethereum house address and from the Ethereum deposit address, and of a separate ETH send from the Ethereum house address and from the Ethereum deposit address, selecting the particular Bitcoin output with coin control | 11, 14 |
| V2, V9, V12 | Duplicate withdrawal across a crash and across two daemons: `a_duplicate_withdrawal_after_a_crash_answers_the_first_id_once`; `two_daemons_cannot_duplicate_a_withdrawal` | 9, 13 |
| All | Dress rehearsal on both rails (testnet4, Sepolia) on a rehearsal twin (V18.6), exact release, real device; then 24 h of clean reconciliation zero-funded and the owner's go | 11, 13 |

This replaces, for the money journal, 1m's Done-when items 16 (sweeps and top-ups), 19 (the hot
wallet restore), 30 (closing with unswept USDT) and 33 (the profile table and "the original
rehearsal"). The other Done-when items stand.

## 6. Build or buy

No new tool is chosen here. The device path (HWI 3.2.0, trezorlib 0.20.2, Bitcoin Core's
watch-only descriptor wallet) is the one plan 1zs's search chose (`001zs:2594`) and the spike
pinned. Two hosted Ethereum providers stay (1m:516).

**Public child derivation (slice S1i).** The workspace already holds a BIP32 implementation:
`bitcoin` 0.32 (`Cargo.lock:657-669`, version 0.32.102, with `secp256k1` 0.29 at
`Cargo.lock:2701-2703`), a dependency of `fbx-journal`, `fbx-api` and `fbx-server`
(`crates/fbx-journal/Cargo.toml:13`, `crates/fbx-api/Cargo.toml:57`,
`crates/fbx-server/Cargo.toml:26`). Its `bip32::Xpub` parses an extended public key and derives
public children (`Xpub::derive_pub`, bitcoin 0.32.102 `src/bip32.rs:737`). Ethereum's BIP44 path
is the same secp256k1 derivation, and Keccak-256 comes from `sha3` 0.12, already a dependency
(`crates/fbx-journal/Cargo.toml:21`). So S1i adds `bitcoin` and `sha3` to `fbx-operator` at the
versions the lock file holds, and no new package. No crate uses `bip32` today (a search of
`crates/` for `bip32` and `Xpub` finds nothing). A second implementation would add a package
to review for no gain.

## 7. Not verified

- Whether HWI shows the passphrase prompt on a real device (the spike got the hidden xpub but did
  not capture the screen).
- Node sync today, and whether the node host has room for the second database.
- Whether the device shows the house change as change or as a recipient on mainnet (V10.5).
- Whether Trezor Suite, on the supported version and configuration, displays each journal address
  and the Ethereum account index in use, selects the particular Bitcoin output, and completes
  each dust send; V21's gate is the proof before real funding and has not yet been passed.
- The prices in V16.2 are the plan's, not read today.
- That a mainnet journal takes `deposit_removed` and `withdrawal_reopened` as a test journal does.
  The internal-call matrix journals the removal on a test journal
  (`crates/fbx-api/tests/internal_calls/mod.rs:125`); no mainnet test of V7.4 was read.
- The launch path, renderer and launch check (V18) and the complete-transaction authorization
  (V19; gap G6) are not built; none of S1b's or S1c's refusals was run.
- The crash rehearsal at V19.6's four boundaries, the post-expiry cancel fence, and the
  replacement race of V12 were not run.
- The journal answer's classification and the bindings read (G13, slice S1h) are not built.
  The custody decoder's shape was read at fbx-custody main 3f6189a, not run.
- The operator binding check (G14, slice S1i) is not built, and no derivation was run against a
  device's xpub. The key versions per rail were read from trezor-firmware's main branch, HWI
  3.2.0's source and fbx-custody's code, not from a run of the pinned trezorlib; the export spike
  G14 names pins them before S1i is briefed.
- The closing acknowledgement (V17.6, slice S1j) is not built, and neither is custody's check.
  Its order (fence, drain, W, acknowledgement check, inventory signatures) was read from custody
  spec 6 on q/cs7 a269155, not run.
- The rehearsal twin (V18.6, slice S1b part 3) is not built. Its derivation rule was checked
  against q/s1b1 e45b85cb's Money v0 inference by reading, not by running it.
