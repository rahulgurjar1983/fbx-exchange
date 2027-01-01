# Spec 1m: the mainnet pilot

Status: approved by Rahul at gate 1, 2026-11-13 ("Agree with your recommendations on all decisions"), with every recommendation below; draft 5, after Codex rounds 1 to 4 (the cap for a money spec). Slice 2 of the pilot plan Rahul
approved on 2026-11-13. **Amended 2026-12-04 by plan 1zs** (owner's decisions of that day: Variant M
manual signing, the flow caps, the holdings stop phases, the lifetime budget and the bot's funding);
where the two differ, plan 1zs wins. It amends spec 1c (record format 2) and fbx-custody's spec 3 (testnet
custody). Both stay as they are for test journals.

**Amended 2026-12-13 by the certification profile** (sections 1-5, 7-9 and Done-when 33): a
disposable, two-asset, owner-only launch that holds real money only after both rails are proved, with
a one-shot budget and a post-launch narrowing of the caps. Plan 1zs's launch values and Variant M
stand unchanged.

## Why

The pilot moves real money: at most US$100, only Rahul's. The approved specs keep real money out
on purpose. Format 2 allows only test rails (1c section 2). The node backend serves only regtest and
testnet4 (`chain_network` in fbx-custody-node). This spec lets one journal, the pilot's, hold real
BTC and USDT with our own keys. A custody provider (spec 3e) still comes before production.

**What this spec can and cannot promise.** No one can stop coins arriving at an address once it is
shown, and prices move. So US$100 is a **target, not a hard cap**: Rahul sends only what the caps
allow, and the system prices everything the keys hold and stops showing addresses when the total
passes the target (section 3). Holdings can overshoot it if coins arrive unasked or prices rise. A
thief who breaks into the custody host can take whatever the keys hold at that moment. The pilot
accepts that loss.

**No real money goes in at gate 1.** Approving this spec approves the design. Funding needs gate 2
(sweeps, spec 3b, built and tested) and gate 3 (the signed go/no-go checklist).

## 1. The pilot journal

- **Rails.** Format 2 gains three rail ids: `BTC/bitcoin`, `USDT/ethereum` and `ETH/ethereum`. The
  token of `USDT/ethereum` is Tether's contract `0xdac17f958d2ee523a2206206994597c13d831ec7`,
  pinned here; replay refuses any other. Minimums stay spec 3's: 10,000 satoshis, 1 USDT, 0 for ETH.
- **One kind per journal.** A journal whose rails include a mainnet rail is a **mainnet journal**.
  All its rails are mainnet. The writer, the database and replay refuse a launch that mixes them,
  and a `format_upgrade` to mainnet rails. A mainnet journal is born at format 2, so its B is 0.
- **Only one.** The deployment names the one authorised pilot journal by its launch hash. The
  custody service refuses to run for any other mainnet journal. It signs only while it holds the
  custody lease from the exchange's writer (spec 3), so two copies of the service, even on the same
  journal, never both get a signed attempt into the journal. **Fencing:** the lease carries a token
  that rises with each holder. The writer journals an `attempt_authorized` and a
  `withdrawal_prepared` only from the current token. The service signs only while its own monotonic
  clock says at least 10 of the lease's 30 seconds remain, and abandons a signing call after 5
  seconds, discarding whatever it returns. **A manual adapter** (plan 1zs section 2, Variant M) is
instead held by continuous renewal, discards any signature on a lease change, keeps no copy
outside its memory and the journal, and cannot prepare a `send` or `bump` more than 60 minutes after
its authorization, except to journal bytes already mined while the rail is paused, never to be
broadcast (plan 1zs R1x); the 10 and 5 second rules bind the custody service only. A correctly running service broadcasts only bytes that are
  journaled and inside the verified run. **What this guarantees:** fenced authorization and journal
  admission, not that two processes can never produce a signature: a stalled old call may still
  return one after a new holder starts. Those bytes are never journaled and never broadcast by a
  correct service. The hot secrets' SSM policy names one instance id
  (`ec2:SourceInstanceARN`), so attaching the role to another instance does not open them.
  **Failover:** the old instance is isolated (its security group emptied, then stopped) before the
  policy moves and the new service starts. **Left over:** an old host that cannot be reached to
  isolate still holds the secrets it read, and a broken or hostile copy of the service there could
  sign and broadcast outside the journal; reconciliation would show the shortage and pause the rail.
  Anyone with AWS administrator rights can change the policy; that is Rahul.
- **Production rules.** A mainnet journal runs only in production configuration: the server's
  start refuses the faucet, certification liquidity and the certification key command (spec 1,
  "Production"; spec 1b). Keys come only from spec 1k's journaled path. Replay refuses
  `faucet_credit` in a mainnet journal.
- **Caps always on.** In a mainnet journal, `day`, `deposit_day`, `exchange_day` and `net` are
  never `null` for BTC and USDT, at launch or in any `limits_changed`. `deposit_day` is one
  account's credits per UTC day, a key of pilot-rules journals, mainnet and rehearsal (plan 1zs
  section 3.2; plan 1zr section 3). The launch carries
  exactly plan 1zs's launch values (`deposit_day` 180,000 sat and 100 USDT; `day` and
  `exchange_day` 1,800,000 sat and 1,000 USDT; `net` 90,000 sat and 50 USDT). A `limits_changed`
  may set any value from 0 up to plan 1zs's maxima (section 3.3), never above. Raising a maximum
  needs a new amendment.
- **Enrolled accounts.** Pilot registration is invite-only (spec 1l). Each seat's account is
  admitted by `pilot_account_enrolled {account, seat, nonce, operators}`, signed by both operators.
  Its signed text attests that the account is Rahul's and plays that seat. In a mainnet journal the
  writer and replay refuse, for any account not enrolled: an order, a deposit address, a credit and
  a withdrawal. A seat is one of `retail-1`, `retail-2`, `maker` and `auditor`; each seat has at most
  one account.
- **The certification profile.** A mainnet journal, or the profile's pilot-rules rehearsal journal
  (plan 1zr section 3), may be launched as the **certification profile**:
  two customer assets, BTC and USDT, with ETH only as gas; exactly one enrolled account, Rahul's own,
  in one seat; signup closed; trading disabled for the journal's lifetime; and both rails proved
  before any mainnet transfer, house funding included (section 4). It is the same journal form as the
  pilot, so its launch keeps plan 1zs's exact launch values (the caps paragraph above; plan 1zs
  section 3.3); the profile narrows them after the launch, never at it (section 3). The owner's
  account is the one `pilot_account_enrolled`; the operators enrol no other, and the preflight refuses
  to fund a journal that holds another. The invite file is empty, so every registration is refused
  `invite` (spec 1l); the owner's account is made before it is emptied, and the preflight refuses to
  fund while that file is non-empty. **The profile's designation is the launch, not a record's
  position.** Format 2's `launch` gains the optional key `certification_profile` (`true`), as
  `pilot_rules` is optional (plan 1zr section 3); it is taken only in a pilot-rules journal — a
  mainnet rail set or one of plan 1zr section 3's rehearsal rail sets — never in an ordinary test
  journal, and it designates the journal as the profile. Replay derives it from the launch, and
  encoding 4's `pilot` section carries it (a journal's rails do not tell a profile from an
  ordinary pilot, so it is explicit), so a snapshot restore and the tail keep it. Trading is
  disabled for the journal's lifetime: `market_halt` is recorded on as the first record after
  `book_listed`, before any order and before any `seal`; the writer and replay refuse every
  `market_halt on:false` in a journal whose `launch` carries `certification_profile`, forever, also
  after a restart (plan 1zt section 2). The preflight refuses to fund such a journal without that
  first-record halt, or with an order or a `seal` (plan 1zt section 2), so no batch ever trades. An
  ordinary journal whose halt happens to be that first record is not the profile, and keeps its
  usual resume. This is a one-shot launch whose funds and fees are in section 3.
  **Use gate.** The owner approves this amendment — the narrower profile and its acceptance
  table — and section 8's residual treatment before the profile is used; the approval names the
  launch hash and is recorded with it, and the preflight refuses to start without it. The
  approval of 2026-11-13 predates this amendment and is not this approval.

## 2. Rahul's wallets: one inventory

The allowlist and the proof that money is Rahul's are one list: the **owner inventory**, per rail.

| Record | Key | Effect |
| --- | --- | --- |
| `owner_wallet_added {rail, address, evidence, active_at, nonce, operators}` | (rail, address) while pending or active | The address is **pending**, then **active** from `active_at`. |
| `owner_wallet_removed {rail, address, nonce, operators}` | (rail, address, seq) | A pending or active address becomes **removed** at once. |
| `owner_wallet_confirmed {rail, address, recovery, nonce, operators}` | (rail, address, recovery) | A **suspended** address (section 5) is active again. |

The states and moves, exhaustively. Any move not listed is refused by the writer and by replay.

| From | Record or event | To |
| --- | --- | --- |
| none or removed | `owner_wallet_added` | pending |
| pending | the first record whose `time` is at or after `active_at` (no record of its own; replay and restore derive it the same way) | active |
| pending, active or suspended | `owner_wallet_removed` | removed |
| pending or active | `region_loss_recovery`, added within 24 hours before its cut | suspended |
| suspended | `owner_wallet_confirmed` for that recovery | active if `active_at` has passed, else pending |

An add while the address is pending, active or suspended is refused. A suspended address is not
active.

- **Addresses are canonical.** A Bitcoin address is bech32 (P2WPKH) or bech32m (P2TR), lower case,
  with the human-readable part `bc` and a valid checksum. An Ethereum address is `0x` and 40
  lower-case hex, not the zero address, not the token contract, not one of our own. Any other
  spelling or network is refused, so one address has one spelling.
- **Two operators sign** the record's canonical bytes: the tag (`fbx-owner-wallet-added-v1` or
  `fbx-owner-wallet-removed-v1`), the pilot journal's launch hash, and every body field except
  `operators`. Nonces share the journal's one nonce set.
- **The delay.** `active_at` is at least 24 hours after the record's `time` (the writer's trusted
  clock). A removal takes effect at once. Adding an address again after a removal starts a new 24
  hours (the table above).
- **Evidence.** A message signed by the address (BIP-322 simple for Bitcoin, EIP-191 for Ethereum)
  over `FBX pilot owner wallet <launch hash> <rail> <address>`. It proves **control** of the address,
  not who controls it; the two operators' signatures add the attestation that it is Rahul's. Binding
  the launch hash stops a proof being reused for another journal. The operators check the proof
  before they sign; replay checks only the operators' signatures.
- **Trusted time.** `active_at` is compared with the writer's record `time`. The writer writes no
  record while its clock is untrusted (spec 1), so the delay cannot be shortened by a clock fault.
- **Withdrawals** go only to an active inventory address of the rail. The writer checks at
  `withdrawal_requested`, and replay checks the same.
- **The signing boundary.** A signed attempt is usable by anyone once it exists. So the check comes
  **before signing**. In a mainnet journal, before it signs, the service asks the writer for
  `attempt_authorized {id, attempt, kind, destination, amount, inputs_or_nonce, fence}`: the exact
  unsigned transaction's terms. The writer journals it only if the destination is active at that
  position and the fence token is current. The service signs only once that record is inside the
  verified backup run, and signs exactly those terms; the writer then refuses a `withdrawal_prepared`
  whose signed bytes differ from its authorization. A removal and an authorization are ordered by the
  journal itself, so after a committed removal no attempt to that address is ever authorized.
- **After a removal.** An attempt authorized before the removal may have been signed, even if its
  `withdrawal_prepared` never arrived (a crash between signing and journaling). So the service treats
  every authorized attempt as live until the chain proves otherwise, prepares spec 3's cancel over
  the same inputs or nonce (Bitcoin: a conflicting spend to the house; Ethereum: a zero-value
  self-send at the same nonce), and pages. The attempt is dead only once the cancel is final.
  **Left over:** money sent to a just-removed address by an attempt authorized before its removal.
  Every address on the list is Rahul's, so the pilot accepts that.
- **Deposits** are credited only when they come from Rahul's wallets: for USDT, the `Transfer`
  log's `from` is an active inventory address; for BTC, every input's previous output pays an active
  inventory address. **When it is decided:** at the journal position where the writer records the
  deposit's disposition, against the inventory active at that position. The custody service sends
  the origin addresses with the credit, the disposition record carries them as `origin`, and replay
  re-decides at the same position. A reorganisation removes the occurrence; a re-inclusion is a new
  occurrence, decided afresh at its own position.
- **Strangers' money.** Any other deposit, even to a seat's address, goes to suspense with the new
  reason `unknown_origin`. It counts in holdings and waits for spec 3e's on-chain return. **It is
  never credited:** in a mainnet journal the writer and replay refuse `suspense_credited` for an
  `unknown_origin` entry, forever, whatever the inventory later holds. Of the other suspense
  reasons, only `over_limit` from an inventory origin is credited, once there is room (spec 1c),
  and `rail_stopped` from an inventory origin, once its rail is not paused or closing and deposits
  are resumed, to its original bound seat under plan 1zt's finality, binding and cap checks;
  any suspense arrival with a bound seat can be credited only to that seat (plan 1zt, issue #334);
  `below_minimum`, `unassigned` and `wrong_asset` stay in suspense for spec 3e like
  `unknown_origin`.
- **A cap bounds credits, not arrivals.** The certification profile's narrowed caps (section 3)
  change what an address credits; they do not limit what someone may send to an address already
  shown, and they never refuse a transfer on the chain (section 3's funding stop already says
  this). An arrival from an active inventory address above `deposit_day` or `net` is `over_limit`
  suspense; one from any other origin is `unknown_origin`; both are recorded and wait. So the
  profile's one owner deposit is credited up to the narrowed cap; a second send before the
  owner's withdrawal is `over_limit` because N is at `net`, while after a withdrawal has freed N
  and a later UTC day has reset `deposit_day` it can be credited (plan 1zs section 3.2). The caps
  therefore bound credits, not "once": the one-shot budget is the owner's action and the
  preflight's one-time authorization (section 3), not a cap. House funding to a house address is
  plan 1c's `house_funded`, not this rule; this rule is for a seat's deposit address.
- **The snapshot.** Encoding 4 gains `owner_wallets` (with each entry's state and `active_at`),
  `enrolled`, every live `attempt_authorized`, `certification_profile` (present exactly for the
  profile, section 1), and each rail's three flags (section 5). As spec 1c did, the schema, the
  Python encoder, its state file and the line checker change first, as the step-0 gate.

## 3. Holdings and the US$100 target

- **Holdings** are everything the pilot's keys control, per asset, read every minute: every deposit
  and house address, pending transfers and suspense included, and ETH gas everywhere.
- **Valued conservatively.** BTC at the higher of the exchange's reference price and the last hour's
  high on two public price sources; USDT at 1; ETH at the higher of two public sources. A price older
  than 5 minutes, or one source missing, counts as no price.
- **The funding stop.** When holdings are worth more than the stop (US$100 at first; US$500 only
  after plan 1zs section 3.5's procedure, resuming under US$450), or cannot be priced, the rail
  enters **funding stop** (section 5): no new addresses are shown and pages go out. Addresses
  already shown can still receive coins; those are credited or held by the rules above. Withdrawals
  stay open, so Rahul can bring the total down. The stop lifts by itself when holdings are back
  under US$90 (US$450 in phase 2) and priced. The lifetime funding budget (US$300 for the first phase) is a procedure,
  not code (plan 1zs section 3.6).
- **Gas.** The ETH house is funded only up to 0.01 ETH, and a gas top-up to a deposit address is
  1.5 times the sweep's fee bound less the address's final ETH balance, never below 0
  (fbx-custody spec 6, decision 5). ETH counts in holdings like the rest.
- **The certification profile's budget.** The profile of section 1 is funded once, with no
  replenishment: at most 30,000 sat of BTC, of which one customer deposit is 10,000 sat (the rail's
  minimum) and the remaining 20,000 sat is the house fee allowance (`python3 -c
  "print(30000-10000)"`); one USDT deposit of 5 USDT, 5,000,000 micro-USDT (`python3 -c
  "print(5*10**6)"`); and at most 0.003 ETH of exchange gas, 3,000,000,000,000,000 wei (`python3
  -c "print(int(0.003*10**18))"`), budgeted separately from the two assets. This is the profile's
  funding budget in place of plan 1zs's US$300 lifetime budget and its phase-2 procedure; the
  holdings stop of this section is unchanged and applies as written. The narrow caps bound credits,
  not "once": a second deposit before the owner's withdrawal is `over_limit` at N's `net`, but a
  withdrawal frees N and a later UTC day resets `deposit_day`, so the one-shot budget is the
  owner's action and the transfer admission below, not a cap (section 2). Before any funds are
  admitted, both operator keys sign one `limits_changed` lowering `deposit_day`, `net`, `day` and
  `exchange_day` to 10,000 sat and 5,000,000 micro-USDT (plan 1zs section 3.3's maxima still bound
  it, and the launch values are untouched). The preflight refuses to admit funds until that change
  is in force. **The authorization is journaled and one-time.** That one `limits_changed` is its
  evidence: the preflight writes it once, only when every gate above passes, and never a second; it
  authorizes the profile to hold funds and is not written per transfer. A **funding** is a
  `house_funded` on a profile rail or any arrival at the profile's seat address (credited, or held
  in suspense as `over_limit`, `unknown_origin` or `rail_stopped`). **Each intended house funding
  after the authorization is admitted against the committed budget, not by a new narrowing.** The
  preflight replays the journal, sums the fundings already recorded per asset plus every open
  reservation, and admits the next transfer only while the committed total above still covers it;
  a house funding that would pass the one-shot budget is refused before it is sent, and no second
  narrowing or authorization is written. **A funding in flight is durable evidence.** Before it
  broadcasts a house funding, the preflight writes that transfer to its own durable reservation
  file — `asset`, `rail`, `amount`, `destination` and the exact transaction identity (`txid`, or
  the Ethereum transaction hash), fsynced before the send — as plan 1zs section 3.6 keeps the
  budget's reservations. It admits no next funding on that asset while any reservation for it is
  open, and it reconciles each open reservation against the chain on every start and before it
  admits another funding on the asset: a seen arrival writes the `house_funded` and closes it; a
  transaction proven never broadcast closes it; a conflicting spend closes it only once that
  conflict is final (Bitcoin's 6 confirmations, Ethereum's finalized cut, section 4), because an
  unfinalized conflict can be reorged out and let the original land after another funding is
  admitted; anything it cannot tell is fail-closed and admits nothing. A reservation therefore
  stays open, and admits no next funding on its asset, until the original has landed or can no
  longer land. **An arrival is always recorded.** A `house_funded` is the chain's disposition, so
  the writer records it whenever the chain shows it, even when the total then passes the budget;
  passing refuses every later funding, never the arrival. The seat's BTC and USDT deposits are
  external transfers to a shown address: they do not consult the preflight, the writer records
  them, section 2 bounds them, and the owner's action — never send more — is the boundary.
  **On restart** the preflight reads the journal by replay and its reservation file: exactly one
  `limits_changed` narrowing, the `house_funded` records and the open reservations are the durable
  authorization, evidence and count, so it resumes admitting each remaining house funding the
  committed total still covers only after it reconciles every reservation. If it cannot establish
  exactly one narrowing, cannot read its reservations — a missing file is unknown, not empty — or
  cannot tell what has been funded, it refuses the authorization or the transfer it was about to
  admit (fail-closed).
  Before it starts it reserves the fees per sender, because a global sum can pass while the sender
  that must pay the next fee has too little. Let `F` be the max fee per gas the adapter will set
  (plan 1zr check 6). The top-up to the seat is `1.5 × 90,000 × F`; the sweep spends `90,000 × F`
  of it, leaving `45,000 × F` stranded at the seat, which no code returns to the house (section
  8's residual funds; a later top-up of the same seat counts it, fbx-custody spec 6, decision 5).
  The house covers the top-up value and its own gas (`21,000 × F`), the USDT withdrawal's
  gas (`90,000 × F`) and the recovery cancel's gas (`21,000 × F`), `267,000 × F` in all
  (`python3 -c "print((int(1.5*90000)+21000+90000+21000)*10**10)"` is 2,670,000,000,000,000 wei at
  10 gwei, under 3,000,000,000,000,000; the stranded
  `python3 -c "print(int(1.5*90000*10**10)-90000*10**10)"` is 450,000,000,000,000 wei). The seat
  needs `90,000 × F` (`python3 -c "print(90000*10**10)"` is 900,000,000,000,000 wei), which the
  top-up must cover. **Before the first transfer, house funding included, the house is not yet
  funded, so the preflight checks the committed funding, not a balance an unfunded house cannot
  hold.** The committed 0.003 ETH must cover the house's `267,000 × F`, whose top-up value leaves
  the seat at least the `90,000 × F` its sweep spends, and the committed BTC allowance must cover
  its fees; a committed total the estimates do not cover refuses the start and makes no transfer.
  At 10 gwei the 0.003 ETH budget leaves 0.00033 ETH after the four (`python3 -c
  "print(3*10**15-(int(1.5*90000)+21000+90000+21000)*10**10)"` is 330,000,000,000,000 wei), and a
  higher F that passes `267,000 × F` past the budget is refused, never started. **A landed house
  funding does not block the next one.** A house funding is admitted against the committed total
  above, not against a balance it is meant to raise, so a partial house funding never blocks the
  next intended funding. **Before a forward operational transfer — the top-up, a sweep or the
  withdrawal — the preflight checks the sender's actual balance** against the reserve the
  operations that remain still need, counted from completed operations: before the top-up is final
  the house owes the top-up value, its gas, the withdrawal and the cancel, `267,000 × F`; once the
  top-up is final it owes the withdrawal and the cancel, `111,000 × F`; once the withdrawal is
  final it owes the cancel alone, `21,000 × F`. **A recovery cancel is checked against its own fee
  alone.** The preflight checks only that the house holds the cancel's `21,000 × F`
  (`python3 -c "print(21000*10**10)"` is 210,000,000,000,000 wei at 10 gwei), never the reserve the
  operations that remain still need, and admits the cancel whatever its state: a pending top-up or
  withdrawal does not block it, because a live attempt must stay cancellable while its gas exists.
  The seat, once its top-up is final, owes its sweep,
  `90,000 × F`; the `45,000 × F` the top-up leaves over is not a reserve. At 10 gwei the house
  holds 0.00144 ETH after the top-up (`python3 -c
  "print(3*10**15-(int(1.5*90000)+21000)*10**10)"`), which covers the `111,000 × F` it then owes
  (`python3 -c "print((90000+21000)*10**10)"` is 1,110,000,000,000,000 wei); a landed balance short
  of the still-owed reserve refuses the next forward operational transfer, for example because the
  owner sent less than committed. A global sum is not enough.
  The top-up is the 1.5 times sweep estimate above, not plan 1zr's 0.01 ETH ceiling. Plan 1zr's
  recovery paths draw from the same reserve, but a recovery cancel needs only its own fee as above;
  a path the reserve cannot cover leaves the attempt unsent with its hold in place. If the
  committed sum passes its funds the profile does not start; if a landed sum does, it makes no
  next forward operational transfer.

## 4. Custody on mainnet

These amend fbx-custody's spec 3.

- **The node backend on mainnet.** `chain_network` accepts `main` only for the authorised pilot
  journal (section 1). It refuses `main` for a test journal and a test chain for a mainnet one.
- **Finality.** Bitcoin: 6 confirmations. Ethereum: at or below the agreed finalized cut (below).
- **Bitcoin wallet.** On mainnet the backend never creates a wallet. Under Variant M (plan 1zs),
  the form every pilot-rules journal runs, mainnet and rehearsal alike, it refuses a wallet that is
  missing, not a descriptor wallet, holds a private key or is encrypted: the node holds a
  watch-only wallet of the hardware wallet's public keys, nothing is unlocked, the device signs a
  PSBT the wallet made, and the automated custody service refuses a pilot-rules journal
  (fbx-custody spec 6, decision 1). The automated variant instead refuses a wallet that is
  missing, unencrypted or not a descriptor wallet, unlocks it for one signing call and locks it
  again at once; its passphrase is an AWS SSM SecureString (KMS) that only the instance role reads.
  In both, change pays the rail's journaled house address (Bitcoin Core's `changeAddress` option),
  never a fresh internal address, so replay can hold every output of a signed transaction to an
  active owner wallet or the house. In a mainnet journal `house_address` carries both operators'
  signatures (spec 1c).
- **Ethereum keys.** Account `i`'s address is `m/44'/60'/0'/0/<i>`, and `i` is journaled with its
  `deposit_address`. The house address is index 0. Under Variant M no seed is on a server: the
  adapter derives addresses from the account extended public key the hardware wallet exports, each
  checked on the device's screen, and the device signs (fbx-custody spec 6, decision 2). If Rahul
  approves fbx-custody spec 6's dedicated seed and account (its owner decision 2), the account
  level becomes `1'`; the index keeps its meaning. The automated variant keeps one BIP-39 seed in
  SSM like the passphrase. Transactions are EIP-1559 envelopes built and checked by custody's own
  codec, proved against anvil and the step-0 parser (fbx-custody spec 6, decision 4).
- **Sweeps.** USDT at a deposit address must reach the house address before it can pay a
  withdrawal, and the deposit address first needs gas. Spec 3b (slice 7) designs their records and
  state machine: authorisation, nonce ownership, the backup gate, fees from the ETH house,
  reorganisations, duplicates and reconciliation. Their records join this amendment's step-0 gate.
  **No real money goes in before they are approved and built** (gate 2).
- **USDT checks.** Tether's contract is not a standard token: `transfer` returns nothing, and it can
  be paused, blacklist addresses, charge a fee, or forward calls once `deprecated`. Its runtime code
  is **pinned here**: 11,075 bytes with Keccak-256
  `0xb44fb4e949d0f78f87f79ee46428f23a2a5713ce6fc6e0beb3dda78c2ac1ea55`, measured at finalized block
  26,403,638 (hash `0xb9511fcd…02b9`) on two independent public endpoints on 2026-11-13, both agreeing,
  with `basisPointsRate` 0, `maximumFee` 0, `deprecated` false, `paused` false and 6 decimals. At
  start and every minute, at the agreed finalized cut on both providers, the service checks: chain
  id 1; that code hash; `deprecated` false; `paused` false; both fee values 0; and no controlled
  address blacklisted. Any failure, or the two providers disagreeing, pauses the rail (section 5).
  A change between the last check and the block that mines a send is caught by the evidence rule
  below.
- **Outcomes of a send.** A final receipt with status 0 is a **failed execution**: nothing is paid,
  its gas comes from the ETH house, the nonce is used, and a new attempt may follow once the rail is
  clear. A final receipt with status 1 whose evidence is missing, extra or inconsistent is
  **uncertain**: the rail pauses, the hold stays, and nothing is retried or released.
- **Resolving an uncertain send.** Both operators sign `attempt_resolved {id, attempt, outcome,
  evidence, nonce, operators}`, allowed only while no other attempt of that withdrawal is live.
  `evidence` names the receipt and the balances read on both providers. `paid` books the attempt as
  `withdrawal_completed` would, its network fee from the ETH house. `not_paid` books it as a failed
  execution, the hold kept for a new attempt. A second resolution of one attempt is refused. If the
  receipt's block later leaves the chain, the resolution is undone with it, as a removal undoes a
  completion (spec 3), and the attempt is uncertain again when it returns.
- **Exact evidence.** A transfer counts only with: receipt status 1; exactly the expected
  `Transfer(from, to, value)` log from the pinned contract (its count giving `k`); and, for the
  addresses involved, the token balance at the block minus the balance at the block before equal to
  the sum of that block's logs for the address.
- **Two providers.** Ethereum is read through two independent hosted providers. The **finalized
  cut** is the lower of their two `finalized` heights, each no more than 30 minutes old by its
  block timestamp. Both providers must give the same block hash at the cut height, and each
  provider's finalized head must be at or above it, so the cut is on both canonical chains. A
  deposit or attempt counts only when its block is at or below the cut and both providers give the
  same block hash at its height, the same receipt and the same log. A missing answer, an error, a
  stale head or any difference pauses the rail at once (fail closed) and pages. Reconciliation reads
  both at the same cut.
- **Nonces.** One attempt at a time per sending address. The nonce comes from the journal's prepared
  attempts. A bump reuses the nonce with a higher fee.
- **The Bitcoin node.** A pruned node with the basic block filter index and no `txindex` (spec 1p,
  owner decision 15; Bitcoin Core refuses `-prune` with `-txindex`). It keeps every block since the
  wallet's birth: spec 1p section 7 pages and pauses the rails about a month before pruning reaches
  it, and a block the custody service needs but no longer has is an error, never "not sent". Every
  minute the service compares its tip with two public explorers. **At once:** a different block hash
  at the node's height from any reachable explorer pauses the rail. **After 10 minutes:** the node
  more than 2 blocks behind the higher explorer tip. **After 30 minutes:** both explorers
  unreachable. With one explorer down, the other alone is used. A node whose tip has not moved for
  90 minutes pauses the rail even when the explorers agree with it (a stalled chain is rare enough
  to need a person).
- **The certification profile's rails and fees.** Before any mainnet transfer, house funding
  included, both rails must be working with production configuration: the BTC rail by W11's two
  full green runs of plan 1zb section 16.3 on testnet4 (one deposit and one withdrawal), and the
  USDT rail by plan 1zr section 9's Sepolia rehearsal on the build that includes plan 1zr's S6 (a
  deposit, a top-up, a sweep and a withdrawal), and the preflight refuses the first mainnet send
  until both are green. Both count only when the manual adapter made them with the watch-only
  wallet and a physical hardware wallet, as their record must say (fbx-custody spec 6, decision
  1). Variant M stands unchanged (plan 1zs section 1, decision 1): the owner
  signs every withdrawal and every cancel on the hardware wallet, and no spending key is on any
  server. No BTC transaction pays more than 5,000 sat, refused before signing by the adapter's fee
  check (plan 1zs section 2.3 item 4); a fee spike that makes a transaction pass the cap leaves the
  funds in place and reported, never a higher fee. The ETH budget of section 3 covers the
  gas top-up to the deposit address, the USDT sweep to the house, the USDT withdrawal and one
  recovery cancel (section 5's safety cancel or plan 1zs's sixty-minute cancel); plan 1zr's
  recovery paths draw from the same reserve. The preflight reserves per sender as section 3 states
  — the house against the top-up value, its gas, the withdrawal and the cancel; the seat's top-up
  against the sweep — and refuses to start when either passes its funds.

## 5. Rail states

Each mainnet rail carries three independent flags, each journaled, so each survives restarts,
snapshots and recovery: **paused**, **closing** and **funding stop**. Its effective state is the
strictest flag that is set: paused, then closing, then funding stop; with none set it is open. A
`rail_resumed` clears only paused: a rail that was closing stays closing. The service journals
`funding_stop {rail, on}` each time the holdings rule turns it on or off.

| State | Entered by | Stops | Keeps | Left by |
| --- | --- | --- | --- | --- |
| Open | launch | nothing | everything | - |
| Funding stop | `funding_stop` on, by the service: holdings over the target or unpriced | address display | everything else | `funding_stop` off, by the service: holdings under US$90 (US$450 in phase 2) and priced |
| Closing | `rail_closing`, both operators, only after the deposits stop is off and held arrivals on the rail have been admitted (plan 1zt) | address display; credits except Rahul's own over-limit suspense | withdrawals, sweeps, top-ups, chain watching | never (the pilot ends) |
| Paused | `rail_paused`: the service on any cause below, or one operator by hand | credits, address display, new prepares, sweeps, top-ups, bumps, first broadcasts | chain watching, removals, the status of attempts in flight, rebroadcasting an attempt already broadcast (the same bytes), and safety cancels (below) | `rail_resumed`, both operators, once the cause is clear |

- **Safety cancels during a pause.** A cancel after a removal (section 2) may be prepared and
  broadcast while a rail is paused, with every usual check (fencing, the nonce, the backup gate),
  but only when the chain view is trusted: the two Ethereum providers agree, or the Bitcoin node and
  a reachable explorer agree. When the pause's cause is that disagreement, the cancel waits, the
  attempt stays live, and the service pages.
- **What pauses a rail:** any reconciliation difference, surplus as well as shortage; a USDT check;
  a provider disagreement or outage; the node diverging, behind or stalled; an uncertain send; and a
  region loss. Any one operator may pause by hand (one signature, so either device can stop it);
  resuming needs both.
- **The backup rule stays per record** (spec 3): an address is shown, an attempt broadcast and a
  cursor advanced only when that record is inside the backup's verified run. The same holds for
  sweeps and gas top-ups. On top of that, a verified position older than 5 minutes stops all of
  them.
- **After a region loss**, every rail is paused, and every owner wallet added within 24 hours
  before the recovery's cut is suspended until both operators sign `owner_wallet_confirmed` for
  that recovery, as keys are after a recovery (spec 1k).
- **Every new record kind** (`pilot_account_enrolled`, the three `owner_wallet_*`,
  `attempt_authorized`, `attempt_resolved`, `rail_paused`, `rail_resumed`, `rail_closing`,
  `funding_stop`) has its
  exact schema, signing tag and canonical bytes written into spec 1c's section 4 grammar, its lines
  in the line checker and vectors, and its state in encoding 4, before any Rust (step-0 gate). Each
  signed one is signed over its tag, the launch hash and every body field but `operators`.
- **Other stops.** A `limits_changed` with `day` and `exchange_day` at 0 stops new withdrawals;
  stopping the writer stops trading.
- **The certification profile's rails.** The three flags are unchanged. The funding stop and its
  US$100 threshold are unchanged too, and apply as written; a reconciliation difference still
  pauses and pages. Trading is disabled for the journal's lifetime (section 1), so no batch ever
  makes the closing order checks of section 9 apply; the profile closes over one seat.

## 6. Threat model

| Threat | Stops it | What is left |
| --- | --- | --- |
| The custody host is broken into | Small hot balances (section 3), no inbound SSH (administration through Session Manager with MFA, spec 1p), keys readable only by one instance | Loss up to the holdings at that moment; accepted |
| A hosted provider lies, lags or fails | Both must agree at a fresh finalized cut; fail closed | Both wrong in the same way |
| Wrong chain or token | Chain id, contract, code hash pinned and checked every minute | None known |
| Tether pauses, blacklists, charges a fee or deprecates | Checked every minute; a failed send is booked as failed | Funds frozen by Tether; accepted |
| An operator key is lost or stolen | Both keys sign inventory, limit and adjustment changes and resumes; one operator key can pause a rail or stop a plan 1zt switch | Both are Rahul's: key separation, not two-person approval. A lost key means a new journal |
| A withdrawal to a stranger | The inventory, checked by the writer and replay at the request and at preparation | A broken-into host can sign anything; an attempt prepared just before a removal |
| An odd USDT receipt | Status 1 with odd evidence is uncertain: paused, held, resolved by both operators | None, if the operators judge it right |
| Money from a stranger | Credited only from Rahul's wallets; others to `unknown_origin` | It sits in suspense until spec 3e |
| A second pilot journal or a clone | One authorised launch hash; the custody lease; keys tied to one instance id | An AWS administrator (Rahul) can change the policy |
| The backup falls behind | Per-record gates and the 5-minute stop | None |
| A chain reorganisation | Finality, then removals at any depth (spec 3) | None |
| A bug in our code | Tests first, reviews, small balances, fail-closed pauses | Loss up to the holdings |
| Lost wallet keys | Backups, a restore drill before funding and after every new address range, and a quarterly check that the `age` keys open | Backups or `age` keys lost after the last check |

## 7. Keys, backups and the ceremony

- The two operator Ed25519 keys are made on Rahul's two devices; only their public halves go into
  the launch.
- Variant M's backup model is proposed in fbx-custody spec 6 (decision 17) and needs Rahul's
  approval; until then this bullet and the drill below describe the automated variant. The
  Bitcoin wallet's descriptors (with private keys, ranged, so every derived address is covered)
  and the Ethereum seed are encrypted with `age` to two of Rahul's `age` keys. **Either key alone
  decrypts:** this is for recovery, not two-person control. Copies go to S3 (versioned, Object
  Lock) and to one offline device.
- **The restore drill**, before funding and again whenever the wallet's descriptor range grows: load
  each backup into a fresh instance, check every journaled deposit address and the rail's journaled
  house address (which takes all Bitcoin change) derive the same, check the Bitcoin wallet sees the same coins, and sign a test
  transaction without broadcasting it. A drill is evidence that the backups worked on that day, not
  a guarantee for later; so once a quarter Rahul also opens each `age` key.
- **The certification profile's keys.** The profile uses the same two operator keys, the same
  hardware wallet, and the same `age` backups and restore drill as this section (plan 1zs decision
  1). The drill still runs before funding; the profile adds no key and no signer.

## 8. What spec 3e's controls become

- An allowlist with a delay: the owner inventory, built here.
- On-chain returns of suspense: not built. Rahul's own over-limit deposits are credited once there
  is room; `unknown_origin` funds wait for 3e.
- The travel rule: money moves only between Rahul's own wallets, so none applies; not built.
- A provider holding the keys: replaced by our own keys under the caps; needed before production.
- **The certification profile's residual house funds.** What is left of the 20,000 sat house fee
  allowance, of the 0.003 ETH gas, and any unswept USDT are **residual house funds**. No code
  returns them (spec 3e is not built), so section 9's last reconciliation lists them and the owner
  approves, before the profile is used, that they stay reported as section 9's remainders. They are
  the owner's own money; the profile is used once and not replenished, and its journal keeps
  section 9's retention.

## 9. Closing the pilot

1. Resume any deposits stop with both keys and admit all held arrivals first (plan 1zt);
   `rail_closing` is refused while the stop is active or held arrivals remain on that rail.
   Both operators then sign `rail_closing` on each rail: no new addresses, no new credits except
   Rahul's own over-limit suspense; withdrawals, sweeps and top-ups go on. While any rail is
   closing, the writer refuses new orders in a mainnet journal.
2. Each seat cancels all its orders (cancel-all); a sealed batch ends at its outcome as usual, and
   its queued cancels apply then. When the book is empty, trading has stopped.
3. Rahul's over-limit suspense is credited as room frees; spec 1c credits an entry whole, so an
   entry larger than the cap itself (one deposit of more than `net` or `deposit_day` in force) can
   never be credited and stays for spec 3e. The runbook therefore says: never send more than the cap in one
   transfer. Each seat withdraws to Rahul's inventory, sweeps moving USDT to the house first. The
   daily limits apply, so this can take more than one UTC day; the operators may lower no limit
   below what is left to withdraw.
4. What stays: any suspense entry larger than the cap; any user balance below its rail's minimum
   (under 10,000 satoshis or 1 USDT); the ETH
   house's remaining gas (at most 0.01 ETH, about US$18 at today's price); the houses' dust; and the
   suspense entries spec 3e will return. There is no house or below-minimum withdrawal yet, so these
   wait for spec 3e. The pilot accepts that.
5. The last reconciliation of each asset shows exactly those amounts. Then every rail is paused.
   The journal and its archive stay for seven years, like any other.
6. **The certification profile closes in one pass.** One seat and no orders (section 1), so step 2
   is empty. Both deposits are credited whole at the narrowed caps (section 3): withdraw the
   10,000-sat BTC deposit to an active inventory address, and sweep the 5 USDT to the house and
   withdraw it to the inventory. An arrival above a cap is `over_limit` suspense and stays for
   spec 3e, as in step 3. Then list the residual house funds of section 8 and pause; no
   replenishment follows. Its budget and fees are section 3's, and its rail gates are section 4's.

## Build or buy

| Need | Considered | Choice |
| --- | --- | --- |
| Custody of real keys | BitGo, Fireblocks | Later (3e). BitGo's onboarding is sales-led business verification with no published time |
| Ethereum chain data | Our own node; Alchemy; Infura | Two hosted providers; a node needs over 1 TB and days of sync |
| Ethereum signing | Hand-written RLP; `alloy` | Custody's own EIP-1559 codec with `alloy-rlp`; the hardware wallet signs (fbx-custody spec 6, decision 4; `alloy` failed the custody audit, spec 3b) |
| Bitcoin keys and signing | Hand-rolled; Bitcoin Core's wallet | Bitcoin Core's descriptor wallet, as the node backend already uses |
| Secrets on the host | Files; Vault; AWS SSM with KMS | SSM SecureString: no server to run, access by IAM role |
| Address-ownership proof | Ask; a test deposit; signed messages | BIP-322 and EIP-191, which wallets already sign |
| Prices | Our own feed; public sources | The exchange's reference price plus two public sources |

## Done when

Tests come first, each named by its outcome, and each fails without its code. Every new record kind
is in the line checker, its self-test and the vectors before any Rust.

1. **A mainnet journal is one kind.** Mixed rails, and an upgrade to mainnet rails, are refused by
   the writer, the database and replay.
2. **Only the authorised journal runs.** The custody service refuses a second mainnet launch and a
   cloned journal; keys are unreadable from another instance role.
3. **Production rules hold.** A mainnet start with the faucet, certification liquidity or the key
   command configured is refused; replay refuses `faucet_credit`.
4. **Only Tether's contract is USDT,** and **the caps stay on:** a null cap, a launch other than plan
   1zs's launch values and a cap above plan 1zs's maxima are refused.
5. **Inventory records verify.** A wrong tag, a missing signature, a reused nonce, a proof for
   another launch hash, `active_at` under 24 hours, a non-canonical address, a duplicate add and a
   removal of an inactive address are each refused.
6. **Withdrawals go only to Rahul's wallets.** A request to an address not added, not yet active or
   removed is refused by the writer and replay; the service refuses to prepare after a removal and
   cancels attempts not yet broadcast.
7. **Strangers' money is never credited.** A USDT deposit from a non-inventory address, and a BTC
   deposit with one non-inventory input, go to suspense as `unknown_origin`, also after a restart.
8. **The snapshot holds the inventory and enrolment.** A restore answers every check as replay from
   the launch does; Python and Rust agree.
9. **Holdings stop new addresses.** Holdings priced over US$100 stop address display; under US$90
   they resume; withdrawals stay open throughout.
10. **USDT sends are judged by the chain.** On anvil, a token whose `transfer` returns nothing, one
    returning false on success, a status-0 receipt, a missing log and a balance mismatch are each
    judged correctly.
11. **The USDT checks pause the rail:** wrong chain id, code hash, a fee, `paused`, `deprecated` and a
    blacklisted address, each also when it changes between signing and mining.
12. **Two providers must agree.** A deposit in a block only one provider has, a log in a non-canonical
    block, a stale head, an error and a different receipt each stop the credit and pause the rail.
13. **The node is watched.** A stalled node, a diverging tip and unreachable explorers each pause the
    rail.
14. **Pauses hold.** During a pause each stopped action is refused and each kept one runs; a pause
    survives a restart and a recovery; only a two-operator `rail_resumed` ends it.
15. **Every difference pauses.** A surplus pauses a mainnet rail as a shortage does.
16. **The backup gates every action.** With a fresh but behind verified position, no address, broadcast,
    cursor, sweep or top-up passes its record; a position over 5 minutes old stops them all.
17. **A region loss is safe.** After recovery every rail is paused and recent inventory additions are
    suspended until confirmed.
18. **The wallet fails closed.** A missing or non-descriptor wallet stops the backend, and so does
    one that breaks its variant's key rule: unencrypted for the automated variant, holding a
    private key or encrypted for Variant M (fbx-custody spec 6, decision 1).
19. **The keys restore.** After deposit addresses and a transaction with change are made, the backups restore to a fresh
    instance that derives every journaled address and signs a test transaction.
20. **Only enrolled accounts act.** In a mainnet journal an order, an address, a credit and a
    withdrawal for an account not enrolled are each refused by the writer and replay; a second
    account for one seat is refused.
21. **Authorization comes before signing.** A removal committed before `attempt_authorized` stops
    the attempt before any signature exists; one after it does not, and the service treats the
    attempt as live, cancels over its inputs or nonce and pages. A crash between signing and
    `withdrawal_prepared`, signed bytes broadcast by someone else, a broadcast that times out, and a
    cancel undone by a reorganisation are each handled so. A `withdrawal_prepared` whose bytes differ
    from its authorization is refused.
22. **Origin is decided once, at its position.** A deposit observed late, an inventory address
    removed and added again, a BTC deposit with mixed inputs, and a restart each give the same
    classification on replay.
23. **An odd USDT receipt is uncertain.** Status 1 with a missing, extra or inconsistent log pauses the
    rail and keeps the hold; nothing is retried or released until `attempt_resolved`. Both outcomes,
    a second resolution, a resolution with another attempt live, and a reorganisation of the receipt
    are each handled as section 4 says.
24. **Strangers' money stays in suspense.** `suspense_credited` of an `unknown_origin` entry is
    refused by the writer and replay, also after that address joins the inventory, a restart and a
    recovery.
25. **Every inventory move is checked.** Each listed move is taken, and every other one (an add while
    suspended, a confirmation after a removal, a confirmation for another recovery) is refused;
    replay and a snapshot restore give the same state at every position.
26. **Fencing holds.** A signing call that spans a lease loss is abandoned and never reaches the
    journal, for the service and for the manual adapter (plan 1zs slice 4); a stale service's `attempt_authorized` and `withdrawal_prepared` are refused; failover
    isolates the old instance first.
27. **Safety cancels follow the chain view.** During a pause a safety cancel runs when both sources
    agree, and waits and pages when they do not.
28. **Closing stops trading.** While a rail is closing, new orders are refused; cancel-all empties the
    book, a sealed batch ends at its outcome, and only the listed remainders stay.
29. **Rail flags hold.** In each state every listed action is refused or kept as the table says;
    pausing and resuming a closing rail leaves it closing; funding stop and closing survive a
    snapshot restore and a recovery; one operator pauses, both resume.
30. **Closing works.** In certification, closing a rail with over-limit suspense, one entry larger
    than the cap, unswept USDT and a cap lowered during closing withdraws everything else to the
    inventory and leaves only the listed remainders.
31. **Only the current holder reaches the journal.** While one service holds the lease, a second
    service's `attempt_authorized` and `withdrawal_prepared` are refused; after a failover the new
    holder's are taken and the old holder's refused; the hot secrets do not open from another
    instance id.
32. **The node rules fire.** A diverging hash pauses at once; behind, both explorers down and a stalled
    tip each pause after their time.
33. **The certification profile is accepted by its table.** The profile of sections 1-5 and 7-9
    holds real money only when every row below passes, on the pilot-rules rehearsal journal first
    (plan 1zb section 16.3, which carries `certification_profile`) and then on the mainnet
    journal. The owner approves this amendment and section 8's residual treatment before the
    rehearsal; the approval names the launch hash, and the preflight refuses to start without it.
    On the rehearsal, the BTC rail runs W11's deposit and withdrawal on testnet4 and the USDT rail
    runs plan 1zr section 9's Sepolia journey (deposit, top-up, sweep and withdrawal) with
    production configuration, a reconciliation, a restart and a restore; trading is disabled
    (section 1), so no seat journey and no order runs. A mainnet
    journal launched other than as the profile keeps this item's original rehearsal before any real
    money. Each downstream test fails without its code.

    | Profile rule | Refused or done by | Downstream test |
    | --- | --- | --- |
    | One account, the owner's, in one seat | preflight refusal; the operators enrol no other | `the_certification_profile_enrols_one_account` |
    | Signup closed | preflight refusal (a non-empty invite file); the page's `invite` refusal | `the_certification_profile_refuses_an_open_invite_file` |
    | The profile is designated by the launch, not a halt's position | writer and replay: a `market_halt on:false` is refused only where the `launch` carries `certification_profile` (the mainnet journal or its pilot-rules rehearsal journal); an ordinary journal keeps its resume | `an_ordinary_journal_that_halts_after_book_listed_can_resume`, `a_certification_profile_refuses_a_market_halt_resume` |
    | The owner approves this amendment and section 8's residual treatment before use | preflight refusal without the recorded approval | `the_certification_profile_requires_the_owners_approval` |
    | Trading disabled for the journal's lifetime | writer and replay refuse every `market_halt on:false` in a launch that carries `certification_profile` (the halt is the first record after `book_listed`); preflight refusal of funding without it, or with an order or `seal` | `a_certification_profile_refuses_a_market_halt_resume`, `a_certification_profile_without_an_active_halt_is_refused_funding`, `a_certification_profile_with_an_order_or_seal_is_refused_funding` |
    | Both rails proved before any mainnet transfer, house funding included | preflight refusal: the first mainnet send waits for W11's BTC deposit and withdrawal and plan 1zr's Sepolia USDT journey | `a_mainnet_transfer_before_the_rehearsal_deposit_and_withdrawal_is_refused` |
    | The launch keeps plan 1zs's values; the narrowing comes after launch | writer refusal (a launch at other values); preflight refusal (no funds before the change); both keys sign | `the_certification_profile_keeps_the_plan_1zs_launch_values` |
    | `deposit_day`, `net`, `day`, `exchange_day` at 10,000 sat and 5,000,000 micro-USDT | writer and replay: a credit takes the narrower cap; both keys sign | `the_certification_limits_are_10000_sat_and_5000000_micro_usdt` |
    | One 10,000-sat BTC deposit, 30,000 sat total with the house allowance | writer: a second BTC credit before the owner's withdrawal is `over_limit` (N at `net`); after a withdrawal and a later UTC day it can be credited, so the one-shot budget is the owner's action and the transfer admission, not a cap | `a_certification_second_btc_credit_before_a_withdrawal_is_over_limit`, `a_certification_credit_after_a_withdrawal_and_a_new_day_is_credited` |
    | One 5 USDT deposit | writer: a second USDT credit before the owner's withdrawal is `over_limit`; the rollover and withdrawal rule is BTC's | `a_certification_second_usdt_credit_before_a_withdrawal_is_over_limit` |
    | At most 0.003 ETH, covering top-up, sweep, withdrawal, recovery cancel and plan 1zr's recovery paths | preflight refusal before start unless the committed ETH covers the house (the top-up value, 1.5× the sweep fee, with 45,000×F stranded at the seat, plus its gas, the withdrawal and the cancel) and the seat's top-up covers the sweep; a house funding is admitted against the committed budget, so a partial one does not block the next; before a forward operational transfer (top-up, sweep, withdrawal) the sender's actual balance is checked against the reserve the remaining operations still need (the house 267,000×F before the top-up, 111,000×F after it, 21,000×F after the withdrawal; the seat 90,000×F after its top-up); a recovery cancel is checked against its own 21,000×F alone, whatever remains, so it is admitted while the house covers it; a shortfall makes no next operational transfer | `the_certification_eth_reservation_covers_each_sender` |
    | No BTC fee above 5,000 sat | adapter refusal before signing | `a_certification_btc_fee_above_5000_sat_is_refused` |
    | No replenishment | preflight refusal: the one journaled narrowing is the one-time authorization; each remaining house funding is admitted against the recorded `house_funded` plus open reservations, and an open reservation blocks the next funding on its asset until the original has landed or can no longer land (a conflicting spend only once final), also after a restart; a second narrowing and any funding past the one-shot budget are refused before it is sent; an arrival is always recorded; an external transfer to a shown address is recorded and bounded by section 2, and the owner sends none | `a_certification_replenishment_is_refused`, `a_certification_second_funding_is_refused_after_a_restart`, `a_certification_funding_in_flight_blocks_the_next_after_a_restart`, `a_certification_conflicting_spend_closes_the_reservation_only_when_final` |
    | A cap bounds credits, not arrivals to a shown address | writer: the credit is `over_limit`, the arrival is recorded | `an_arrival_above_the_certification_cap_goes_to_suspense` |
    | Fees estimated against the funds before start | preflight refusal before start when the BTC fees pass the 20,000-sat allowance or the committed ETH does not cover the house's outflow and the seat's top-up; before a forward operational transfer, the sender's actual balance against the reserve the remaining operations still need, and a recovery cancel against its own fee alone | `the_certification_preflight_refuses_when_fees_exceed_the_funds`, `the_certification_preflight_checks_committed_funding_before_start` |
34. **The per-account deposit cap holds** (plan 1zs slices 0 and 1). A credit past `deposit_day` for
    its UTC day is `over_limit`, is credited out only with room on the day of the credit out, and
    replay and a snapshot restore agree.
35. **An unprepared attempt expires** (plan 1zs slice 2). A `send` or `bump` is never prepared more
    than 60 minutes after its authorization, except as a never-broadcast recovery preparation (R1x); then only a cancel is authorized, and the rail takes no
    new request until the withdrawal ends.

## Decisions for Rahul at gate 1

1. Approve this amendment, with sweeps approved at gate 2 before any real money.
2. The owner-wallet delay: 24 hours (recommended) or 1 hour.
3. The holdings limit: stop new addresses above US$100, resume under US$90 (recommended).
4. The two hosted Ethereum providers: Alchemy and Infura (recommended).
5. `unknown_origin` funds, and the ETH gas and dust left at the end (about US$18 at most), wait for
   spec 3e's returns (recommended), rather than building a return now.
6. Any one operator key may pause a rail; resuming needs both (recommended).
7. An attempt prepared just before an address is removed cannot be recalled; accept that window
   (recommended), since every address on the list is Rahul's.
8. Balances below a rail's minimum, and the ETH gas left, stay at the end of the pilot until spec 3e
   (recommended), rather than building house and below-minimum withdrawals now.
9. Never send more than the cap in one transfer; an entry larger than the cap waits for spec 3e
   (recommended), rather than building partial credits now.
10. Fencing guarantees one signer *in the journal*; a stalled old signing call can still return a
    signature that is never journaled or broadcast by a correct service (recommended to accept, as
    with host compromise). Spec 1p's failover starts a replacement signer only after the EC2 API
    shows the old instance stopped or terminated; otherwise it escalates.

## Decisions of 2026-12-04 (owner; plan 1zs)

1. Scope O only. Variant M: custody keys on the owner's hardware wallet; a manual adapter posts to
   the existing custody listener.
2. Flow caps: in 100 USDT and 180,000 sat per account per UTC day; out 1,000 USDT and 1,800,000 sat
   per account and for the venue per UTC day; BTC figures in satoshis, reset by both operator keys
   when BTC moves more than 20%.
3. Holdings stop US$100 for the first 14 days, then US$500 after one full withdrawal and return of
   the whole balance; lifetime funding budget US$300 for the first phase; never refill after an
   unexplained difference; `net` 50 USDT and 90,000 sat while the stop is US$100.
4. The operator bot may trade the owner's money as the ordinary `maker` seat: at most 25 USDT and
   45,000 sat funded, a 10 USDT daily loss stop.

## Amended 2026-12-26 by plan 1zzh (Money v0)

For the money journal only: one owner account, no sweeps or gas top-ups, finalized-only crediting
with a manual reversal, no automatic fee bumping, and its own caps, funding, recovery and
wind-down. Where the two differ for that journal, plan 1zzh wins (`specs/001zzh-money-v0.md`,
section 1 lists each rule of this spec it replaces).
