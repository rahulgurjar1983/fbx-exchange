# Plan 1zr: the USDT on Ethereum format gate

Status: draft plan, 2026-12-04, for review. Risk tier A: money, the journal, custody. It amends
spec 1c (record format 2) and spec 1o (the internal API). It is gate G8's format gate in the
real-money plan (`~/claude/fbx-next/design-review-2026-11-18/real-money-pilot/plan.md`, section 3)
under the owner's choice of **Variant M**: the pilot's Ethereum keys live on a hardware wallet he
holds, an operator-run manual adapter is the custody listener's client, and no automated Ethereum
custody service runs yet. It adds no production code; the slices below do.

## 1. Problem

USDT withdrawals leave the Ethereum house address, so USDT that arrives at a seat's deposit address
must be **swept** to the house, and the seat address first needs ETH for gas, a **top-up** from the
house. Spec 1c has no record for either. It says so three times: "Sweeps and gas top-ups (spec 3b)
join this gate later, with their own records" (`specs/001c-record-format-2.md:74`); "A failed
execution (a final receipt with status 0) has no record in this amendment"
(`specs/001c-record-format-2.md:200`); and a completion books the prepared bound, gas limit times
max fee per gas, "not the gas the chain took" (`specs/001c-record-format-2.md:287`). Spec 3b's
records table (fbx-custody `specs/003b-ethereum-usdt.md`, "Exchange format 2 amendment", read at
fbx-custody `origin/main` 7febc6b) lists the rows but leaves their encoding, replay and snapshot to
this amendment.

What the code does today, measured on fbx-exchange `origin/main` 9c1181b4:

| Fact | Where |
| --- | --- |
| The custody listener routes address, credit, authorize, prepared, broadcast, sent, completed, failed, paid-twice, reopen, cursor, cut, reconcile and the rest; there is no sweep, top-up or failed-execution route | `crates/fbx-api/src/internal.rs:132-162` |
| The operator listener routes only `house_address`, `suspense_credit`, `house_adjust`, `limits_change` | `crates/fbx-api/src/internal.rs:164-169` |
| The EIP-1559 parser refuses every chain id but 1 | `crates/fbx-journal/src/transaction.rs:253`; the line checker likewise, `check/journal_lines.py:356` |
| A preparation's Ethereum terms name Tether's contract as a constant, not the rail's `token`, and require `network_fee` to equal the gas limit times the max fee | `crates/fbx-server/src/ledgers.rs:678-690` |
| A completion's `network_fee` must equal the prepared one | `crates/fbx-server/src/ledgers.rs:611-626` |
| An Ethereum cancel's destination must be a house address | `crates/fbx-server/src/ledgers.rs:1515-1524` |
| A nonce is reserved against every other withdrawal **on the same network**, whatever its sender | `crates/fbx-server/src/ledgers.rs:1563-1583` |
| A gas asset's rail takes no deposit address | `crates/fbx-server/src/ledgers.rs:3917-3921` |
| An address is owned per network: a second binding of a bound address on the same network is refused, even for the same account | `crates/fbx-server/src/ledgers.rs:3944-3951`, `3957-3968` |
| A mainnet journal has one house address per Ethereum network | `crates/fbx-server/src/ledgers.rs:1456-1466` |
| The writer launches test journals only | `crates/fbx-api/src/launch_terms.rs:124-128` |
| A `format_upgrade` whose rails hold a mainnet rail is refused, by the record parser and the chain walk | `crates/fbx-journal/src/record.rs:708-717`, `crates/fbx-journal/src/chain.rs:113-121` |
| Encoding 4 has a mainnet-only `pilot` map (wallets, seats, flags, authorizations, fence) | `check/snapshot_encoding_4.md:94-115` |

## 2. How this enters a running format

- **The format number stays 2.** Every new kind and every changed field below exists only in a
  **pilot-rules journal**: a mainnet journal (1c section 2) or a rehearsal journal (section 3).
  Replay refuses each of them in any other journal, as 1c already does for the ten pilot kinds
  (`specs/001c-record-format-2.md:74`). A test journal keeps every rule of 1c unchanged, so the
  certification journal that runs today is untouched.
- **No pilot-rules journal exists**, so changing the mainnet form of a kind breaks no journal: the
  writer refuses to launch a mainnet journal (`launch_terms.rs:124-128`) and the rehearsal journal
  is new here.
- **A mainnet journal can never gain a kind later.** A mainnet journal is born at format 2 by a
  `launch` (1c section 2). A `format_upgrade` carries the journal's `rails`, so on a mainnet journal
  it would name a mainnet rail, and that is refused (`record.rs:708-717`, `chain.rs:113-121`); and
  format 2 defines an upgrade only from format 1 (`specs/001c-record-format-2.md:109`). So
  everything in this plan must be in the writer **before** the real-money journal is launched.
  Adding it afterwards means a second journal and a second key ceremony.
- **Ordering rule.** Gate G5 (the mainnet launch path) does not merge before slices S0 to S6 of this
  plan are merged. G5's preflight, run on the release binary, replays `record_lines_pilot_eth.json`
  (section 7) and every plant of `check/journal_lines_selftest.py`'s pilot-eth set, each after its
  valid control, through the release's replay. It refuses the launch when a valid journal or a
  control is refused, or a plant is taken or refused with any reason but its named check's. The format itself cannot see a build: `Chain::launch_format_2`
  (`crates/fbx-journal/src/chain.rs:51-60`) launches whatever terms it is given, and only
  `launch_terms.rs:124-128` refuses mainnet today. So the guarantee is this order plus the
  preflight, not a record.
- **Readers.** The writer and `check/journal_lines.py` are the only readers of a pilot-rules
  journal's lines (the custody side reads through the internal API, 1c section 1); both change
  together, so no readers-first gate is needed. An older binary refuses the new kinds by name.

## 3. The rehearsal journal (certification on Sepolia)

Spec 1m asks that "the whole pilot works on testnet" (`specs/001m-mainnet-pilot.md:424`), and
Variant M rehearses on testnet4 and Sepolia with test devices. Today it cannot: the pilot kinds
are refused in a test journal (`specs/001c-record-format-2.md:74`) and the parser accepts only
chain id 1 (`transaction.rs:253`).

- **Definition.** A format-2 `launch` may carry the optional key `pilot_rules` with the value
  `true`, as `faucet_assets` is optional today (`check/journal_lines.py:551`, `faucet_list_ok`). It is
  taken only when the `rails` are exactly `BTC/bitcoin-testnet4`, `ETH/ethereum-sepolia` and
  `USDT/ethereum-sepolia`, or the CI set `BTC/bitcoin-regtest`, `ETH/ethereum-anvil` and
  `USDT/ethereum-anvil`. Such a journal is a **rehearsal journal**. It is a test journal for the
  launch path, so `launch_terms.rs` may launch it today.
- **Rules.** Every check of 1c's "Checks on replay in a mainnet journal" and of this plan holds,
  with three substitutions: the chain id is the network's (`ethereum` 1, `ethereum-sepolia`
  11,155,111, `ethereum-anvil` 31,337); the token is the rail's `token` from the `launch`, not
  Tether's constant; a canonical Bitcoin address has the human-readable part `tb` on testnet4 and
  `bcrt` on regtest. The launch caps are the pilot's exact values, and the faucet is refused.
- **No crossing.** A mainnet journal refuses a transaction whose chain id is not 1; a rehearsal
  journal refuses chain id 1. A `pilot_rules` key on any other rail set, or with any value but
  `true`, is refused.

## 4. Records

All bodies are canonical JSON as every record (1c section 1: keys sorted, decimal strings for
amounts, no duplicates). "Ethereum rail" means `USDT/*` or `ETH/*` on an `ethereum` or
`ethereum-*` network. Grammars are 1c section 4's, and these:

- **Index:** an integer from 0 to 2^31 − 1, the last non-hardened level of `m/44'/60'/0'/0/<i>`
  (BIP 44, SLIP-44 coin type 60; spec 1m section 4, `specs/001m-mainnet-pilot.md:171-174`). If the
  owner approves fbx-custody spec 6's decision 15 (its owner decision 2), the account level becomes
  `1'` under Variant M; the index means the same.
- **Gas:** `{"effective_price": decimal string, "used": decimal string}`, the receipt's
  `effectiveGasPrice` in wei and `gasUsed`. `used` is from 21,000 to the attempt's gas limit;
  `effective_price` is from 1 to the attempt's max fee per gas; their product is the record's
  `network_fee`, at most 2^126.
- **House operation:** a `sweep_requested` or `top_up_requested`. Its **id** is its record's
  sequence number, as a withdrawal's is (`specs/001c-record-format-2.md:85`). Sequence numbers are
  unique, so one `id` space names withdrawals and house operations, and no attempt kind needs a new
  field to say which. Its **sender** is the address that signs its transactions: the seat's
  deposit address for a sweep, the network's house address for a top-up and for a withdrawal.

### New kinds

| Kind | `account` | Body fields (JSON type) | Key |
| --- | --- | --- | --- |
| `sweep_requested` | the USDT house id | `amount` (decimal string, micro-USDT, at least 1), `client_id` (integer 0 to 2^53 − 1), `rail` (a `USDT/*` Ethereum rail), `source` (address) | `client_id`, one space with `top_up_requested` |
| `top_up_requested` | the ETH house id | `amount` (decimal string, wei, at least 1), `client_id`, `destination` (address), `rail` (an `ETH/*` Ethereum rail), `sweep` (integer: a sweep's id) | `client_id`, one space with `sweep_requested` |
| `attempt_execution_failed` | the operation's account | `attempt` (integer), `block` (block), `gas` (gas), `id` (integer), `network_fee` (decimal string, wei), `occurrence` (integer), `txid` (64 hex) | (id, attempt, occurrence), the counter shared with completions, paid-twice records and resolutions |

**Who writes them.** All three are service records: the custody listener's client holding the
custody lease writes them (the manual adapter under Variant M; the custody service later). None
carries a signature: the owner's device signature on the transaction is the authorization that
moves coins, and the writer journals `attempt_authorized` with its `fence` before any signing, as
for withdrawals (`specs/001c-record-format-2.md:180-181`).

**Repeats.** A request whose `client_id` a journaled house operation holds is answered with that
record when every body field is equal, and refused when any differs. A replay that meets a second
record with a seen `client_id` refuses it. `attempt_execution_failed` repeats as a completion does
(1c section 5, `completed`): a call naming the attempt's live failed execution with the same
`txid`, `block` and `gas` answers it; any other call is refused until its reopening.

### Changed kinds (pilot-rules journals only)

| Kind | Change |
| --- | --- |
| `launch` | optional `pilot_rules` (`true`), section 3 |
| `deposit_address` | gains `index`: an index on an Ethereum rail, `null` on a Bitcoin rail; and, on every rail, `nonce` (32 hex) and `operators` (pilot signatures, tag `fbx-deposit-address-v1`), as a mainnet `house_address` is signed (`specs/001c-record-format-2.md:76`). Its nonce joins the shared nonce set of the signed kinds |
| `house_address` | gains `index`: `0` on an Ethereum rail, `null` on a Bitcoin rail; it is in the signed body (tag `fbx-house-address-v1`) |
| `withdrawal_completed`, `withdrawal_paid_twice` | gain `gas`: gas on an Ethereum rail, `null` on a Bitcoin rail. On an Ethereum rail `network_fee` is `used × effective_price`, at most the attempt's prepared `network_fee` (the bound), not equal to it |
| `attempt_resolved` | gains `gas` (gas) and `network_fee` (decimal string, their product, at most the bound); it now names any operation on an Ethereum rail, not only a withdrawal on `USDT/ethereum` |
| `withdrawal_failed` | on an Ethereum rail each proof spender gains `gas`: gas when the spender's `txid` is a prepared attempt of the operation whose gas no live completion, paid-twice record, resolution or failed execution has booked, `null` otherwise. A spender `txid` that appears under several attempts carries the same `block` and `gas` each time and counts once: `network_fee` is the sum of the products over the distinct non-null spenders. Its `proof` also names every authorized `send` or `bump` killed by a live failed execution or a live `not_paid` resolution, with that record's own transaction as the spender (`gas` `null`: already booked), so a reorg of that block reverses the failure through 1c's watch of proof blocks. This replaces 1c's "and no dead one" (`specs/001c-record-format-2.md:179`) in pilot-rules journals |
| every attempt kind | `attempt_authorized`, `withdrawal_prepared`, `withdrawal_broadcast`, `withdrawal_sent`, `withdrawal_cancelled`, `withdrawal_completed`, `withdrawal_reopened`, `withdrawal_paid_twice`, `withdrawal_paid_twice_reversed`, `withdrawal_failed`, `withdrawal_failure_reversed` and `attempt_resolved` may name a house operation by `id`; their `account` is then the operation's house id |

Spec 1c's sentence "No record but a ledger's own kinds and its `balance` records names a ledger
id" (`specs/001c-record-format-2.md:54`) gains: "and, in a pilot-rules journal, the house
operations and the attempt kinds that name one".

### Address bindings

- **Seat addresses.** On an Ethereum network a `deposit_address`'s `index` is one past the highest
  index of the network's `deposit_address` records, starting at 1. Index 0, a gap, a reuse and a
  second index for one account on the network are refused.
- **The ETH rail takes no deposit address.** Spec 3b asked for a second `deposit_address` on the
  gas rail; that is refused today (`ledgers.rs:3917-3921`) and stays refused. The USDT binding
  already owns the address on the whole network (`ledgers.rs:3957-3968`), so a top-up's
  `destination` is checked against it. No second index, no second record.
- **House pair.** Each Ethereum network of the journal has exactly one house address, already
  enforced (`ledgers.rs:1456-1466`), with index 0, journaled on both its rails (the USDT rail and
  the ETH rail, two records as today, `specs/001c-record-format-2.md:111`). A house operation is
  refused until both records of its network are journaled.
- **Both operators sign every seat address.** A wrong binding is the one way a journaled top-up
  could pay an address we do not control, so a pilot-rules `deposit_address` is signed by both
  operators after the owner has seen the address on the device's screen for its path (Variant M,
  "Risks of its own"). The custody client can no longer bind an address alone: the `address` call
  carries the two signatures (section 6). Four seats mean four signing sessions.
- **What replay cannot check:** that an index derives its address. Replay holds no public key; the
  signatures stand for the owner's check on the device. Open question 2.

### Replay checks (each one named check in `check/journal_lines.py`)

1. **Sweep request.** `source` holds a `deposit_address` on `rail`; `amount` is at most the
   source's **sweepable** amount: the sum of the live `deposit_credited` and `deposit_suspense`
   records on the rail whose `identity.to` is the source, minus the `amount` of every sweep from
   the source that is open or has a live completion or live `paid` resolution, minus each live
   paid-twice record of such a sweep. Quarantined and foreign transfers are not sweepable. Refused
   while the rail is paused (1m section 5: "Paused" refuses sweeps), taken while closing or under
   funding stop.
2. **Top-up request.** `destination` holds a `deposit_address` on a `USDT/*` rail of the same
   network; `sweep` names an open sweep whose source is the destination; `amount`, plus the amount
   of every other top-up of that sweep that is open or has a live completion, live `paid`
   resolution or live paid-twice record (each counted once per live record), is at most the
   **top-up cap**, 10^16 wei (0.01 ETH, spec 1m section 3 and 3b's default; Open question 3).
   Refused while the rail is paused.
3. **Sweep waits for its gas.** A sweep's `send` authorization is refused while a top-up of it is
   open (spec 3b: "Wait for final top-up settlement before planning the sweep").
4. **Terms of a house operation.** Every `attempt_authorized` and `withdrawal_prepared` follows
   1c's rules (`specs/001c-record-format-2.md:180-182`) with these terms. A sweep's `send` or
   `bump`: `destination` the network's house address, `amount` the sweep's; the transaction's `to`
   is the rail's `token`, `value` 0, `data` the ERC-20 `transfer` call to the house for `amount`.
   A top-up's `send` or `bump`: `destination` the top-up's, `amount` the top-up's; the
   transaction's `to` is the destination, `value` the amount, `data` empty. A cancel of either: a
   zero-value, empty-data transaction to the operation's sender (the source for a sweep, the house
   for a top-up). So every transaction of a house operation pays only an address the journal holds
   as ours. Chain id and token follow section 3.
5. **Nonces per sender.** The nonce rules of 1c, "Authorization", apply per (network, sender), not
   per network: a nonce is refused when a live authorized attempt of **another operation with the
   same sender** holds it, and taken when only other senders hold it. A `send`'s nonce must be
   above every nonce the same sender consumed by any live final record of ours: a completion, a
   paid-twice record, a failed execution, a resolution, or a live failure's spender that is one of
   our prepared attempts. A reversal of that record takes its nonce out of the set again. A
   withdrawal and a top-up share the house's nonces; each seat address has its own.
5a. **The sender is the operation's.** The writer and replay recover the signer of every Ethereum
   `withdrawal_prepared` from its `tx` (secp256k1 public key recovery over the EIP-1559 signing
   hash, then the Keccak-256 address) and refuse a preparation whose signer is not the operation's
   sender. So a seat nonce is never consumed by a house signature, and a sweep signed by the house
   (a self-transfer that moves no seat token) is refused before broadcast. This replaces
   "Replay does not verify ... nor recover an Ethereum transaction's sender"
   (`specs/001c-record-format-2.md:182`) for pilot-rules journals.
6. **Actual gas.** On an Ethereum rail of a pilot-rules journal, `withdrawal_completed`,
   `withdrawal_paid_twice`, `attempt_execution_failed` and `attempt_resolved` carry `gas`, whose
   product is `network_fee`, `used` at most the attempt's gas limit and `effective_price` at most
   its max fee per gas (both read from the prepared `tx`). This replaces "equal to the attempt's
   prepared `network_fee`" (`specs/001c-record-format-2.md:153`) on those rails. Bitcoin rails keep
   equality.
7. **Failed execution.** `attempt_execution_failed` names a prepared `send` or `bump` of an
   operation that is `sending` or `in_flight`, with that `txid`, and is refused while the attempt
   has a live completion, paid-twice record, resolution or failed execution. It consumes the
   attempt's nonce: every authorized attempt of the operation at that nonce is **dead** while it is
   live, as a `not_paid` resolution makes them (`specs/001c-record-format-2.md:178`). The
   operation goes to `in_flight`, so a new `send` at a new nonce may follow. A withdrawal's hold
   stays.
8. **Uncertain receipts.** `attempt_resolved` follows 1c (`specs/001c-record-format-2.md:183`):
   the rail paused, both operators' signatures, every other live attempt at its nonce. It now
   names any operation on an Ethereum rail. `paid` books as a completion with its own `gas`;
   `not_paid` books as a failed execution with its own `gas`.
9. **Reorg reversals.** `withdrawal_reopened {id, attempt, occurrence}` names a live completion, a
   live resolution or a live failed execution of the operation and undoes exactly what it booked;
   a re-inclusion takes the next occurrence. This reuses 1c's undo of a resolution, which needs no
   new kind (`specs/001c-record-format-2.md:183`). A reopened failed execution revives its
   attempts and their nonce in every state, `failed` and `completed` included, so the nonce is
   reserved again for every operation of its sender, as 1c does for a reopened resolution
   (`specs/001c-record-format-2.md:180`). The operation returns to the state the failure replaced
   only when no later record names its `id`. A revived attempt cannot pay behind a released hold:
   a later `withdrawal_failed` had to name it in its proof with the failed execution's own
   transaction as spender (changed kinds, above), and so had an attempt a `not_paid` resolution killed, so the same
   block's removal also reverses that failure (`withdrawal_failure_reversed`, the hold back, into debt if need be), and the rail stays
   paused until the operators resolve the live attempts.
10. **A credit removed after its sweep.** `deposit_removed` stays a fact, taken whatever sweeps
    exist (1c section 4). A source whose sweepable amount is then below zero takes no new sweep
    until it is back at zero or above. The user's debt follows 1c's rule; the house's USDT on chain
    no longer matches, and reconciliation pauses the rail (check 12).
11. **Our own transactions are not deposits.** 1c already refuses a disposition whose `txid` is a
    prepared transaction's (`specs/001c-record-format-2.md:175`). It now covers sweeps (a
    `Transfer` to the house) and top-ups (ETH to a seat address) by the same rule; the check names
    both.
12. **Reconciliation.** A house operation's principal never appears in `final_unjournaled_out`
    and never in O. Its gas appears in the ETH record as `amount` equal to its actual gas, once per
    final execution not yet journaled at W. Replay refuses an entry for a house operation in the
    USDT record.

### Money moves and conservation

| Record | Moves |
| --- | --- |
| `sweep_requested`, `top_up_requested`, authorizations, preparations, broadcasts, sends, a house operation's `withdrawal_cancelled` | nothing; no block |
| `withdrawal_completed` of a house operation, or a `paid` resolution of one | ETH house −`network_fee` (actual). No principal: the tokens or ETH stay ours, at another of our addresses |
| `withdrawal_completed` of a USDT withdrawal on Ethereum | as 1c, with the actual `network_fee` from the ETH house |
| `attempt_execution_failed`, a `not_paid` resolution (any operation) | ETH house −`network_fee`; a withdrawal's hold stays |
| `withdrawal_paid_twice` of a house operation | ETH house −`network_fee`; no principal |
| `withdrawal_failed` of a house operation | ETH house −`network_fee` (our spenders' gas); no hold to return |
| `withdrawal_reopened` of any of the above, `withdrawal_failure_reversed`, `withdrawal_paid_twice_reversed` | the exact reverse, once |

**Who bears gas.** The ETH house ledger, `ff010000000000000000000000455448` (1c's ledger id rule,
`specs/001c-record-format-2.md:54`; `ETH` is `455448`), pays every network fee on every Ethereum
rail: withdrawals, sweeps, top-ups, cancels and failed executions. No user is charged: a
withdrawal's `fee` stays `"0"` (`specs/001c-record-format-2.md:58`). The ETH house may go below
zero through these records too, added to 1c's list (`specs/001c-record-format-2.md:55`); its
funding is `house_funded` from the owner's wallet.

**Conservation** (1c section 4) is unchanged in form. O(ETH) gains the `network_fee` of every live
house-operation completion, paid-twice record, failure, failed execution and resolution, and of
every live failed execution and live resolution of a withdrawal. O never counts a house
operation's `amount`. G counts every such `network_fee` once, and each reversal, as 1c counts a
completion's network fee (`specs/001c-record-format-2.md:59`). N, `day` and `exchange_day` do not
move.

### What replay cannot check (added to 1c's list)

- That a reconciliation entry's gas is a real final execution unjournaled at W: as for every
  `final_unjournaled_out` entry, that is the service's reading, which the equation then tests
  (`specs/001c-record-format-2.md:165`). Replay refuses an entry naming an attempt whose gas a
  record live **at the cut W** had booked, the same rule 1c applies to resolutions at W
  (`specs/001c-record-format-2.md:184`); a booking after W or reopened after W does not decide it.
- That `gas` is what the chain charged: the adapter reads both providers' receipts. Reconciliation
  finds a wrong value, and every difference pauses a mainnet rail.
- The top-up formula `max(0, 1.5 × bound − ETH balance)` (spec 1m section 3): replay holds only the
  cap. A stranger's ETH to a seat address is unjournaled; it shows as a surplus, which pauses the
  ETH rail until the operators book a `house_adjusted` gain.

## 5. Snapshot (encoding 4, `pilot` map)

The mainnet `pilot` map (`check/snapshot_encoding_4.md:94-115`) gains, appended in this order:
`house_operations` (pairs [`id`, map `kind` (`sweep` or `top_up`), `client_id`, `rail`, `address`
(source or destination), `amount`, `sweep` (id or null), `state`, and the attempt fields of
`custody.withdrawals`]); `executions` (arrays [`id`, `attempt`, `occurrence`, map `txid`, `block`,
`gas`, `network_fee`, `live`, `state_before`]: `state_before` is the operation's state the failed
execution replaced, which a reopening needs); `indices` (pairs [`network`, next index]); `sender_nonces` (pairs
[`network`, `address`, highest consumed nonce]). Completions, paid-twice records and resolutions
carry their `gas`. A rehearsal journal's snapshot carries the `pilot` map as a mainnet one does.
The exact CBOR schema is written into `check/snapshot_encoding_4.md` in slice S0 and encoded by
`check/snapshot_encoding_4.py` before any Rust, as 1c did (`specs/001c-record-format-2.md:267`).

## 6. Internal API (spec 1o amendment)

New custody-listener calls: `POST /internal/v1/sweep {rail, source, amount, client_id}`,
`POST /internal/v1/top_up {rail, destination, amount, client_id, sweep}` and
`POST /internal/v1/execution_failed {id, attempt, txid, block, gas}`. `completed` and
`paid_twice` take `gas` on an Ethereum rail. `authorize`, `prepared`, `broadcast`, `sent`,
`failed`, `failure_reversed`, `reopened`, `paid_twice_reversed` take a house operation's `id`.
`withdrawals(rail)` and `watch(rail)` list house operations beside withdrawals, each with its
`kind`, and `watch` lists failed executions. `address_requests(rail)` returns the index the writer
will take; in a pilot-rules journal `address` takes that `index` with `nonce` and both operators'
signatures, and refuses a stale index, so the caller reads again (3b, "Needs another spec", item
1). The operator route for `attempt_resolved` is gate G4's, not this
plan's.

Amended by the S6 build plan (section 9): `failed` on an Ethereum rail of a pilot-rules journal
takes each spender's `gas`, as section 4's changed kinds give the record; `execution_failed` is
refused while its operation's rail is paused, where only both operators end an attempt (check
8); a `sweep` or `top_up` whose `client_id` a house operation holds is matched before every other
check, so a repeat answers even on a paused rail. Custody may report that a prepared transaction
confirmed; only both operators may declare that it will never confirm (S6 build plan, "Custody
outcomes on uncertain attempts"). As built after code review round 1: a `gas` field on
`completed` or `paid_twice` keeps its presence. Present on a journal without pilot rules, even
null, it is 400 before the lease. In a pilot-rules journal a null `gas` is the record's Bitcoin
form: taken on a Bitcoin rail (the completion carries `gas` null), refused on an Ethereum rail as
missing gas, as an absent field is. A repeat answers only an equal body: a failure's spender gas
is part of it, as a completion's, paid-twice record's and failed execution's gas is.

## 7. Line checker and vectors (spec 1c section 7)

New file **`crates/fbx-journal/tests/record_lines_pilot_eth.json`**, shaped like
`record_lines_mainnet.json` (`operator_secrets`, the same two test keys, `journals`), generated by
`python3 -I check/journal_lines_selftest.py --write-pilot-eth`; a plain selftest run refuses a file
that differs. Two journals:

- **`mainnet_usdt`:** a mainnet launch, the two Ethereum house records at index 0, two enrolled
  seats with addresses at index 1 and 2, a USDT credit to seat 1, a sweep and its top-up, the
  top-up completed with gas below its bound, the sweep authorized after it, completed, reopened by
  a reorg and completed again at occurrence 2; a second sweep whose first attempt ends in
  `attempt_execution_failed` and whose second, at a new nonce, completes; a withdrawal from the
  house and a top-up at different house nonces, a seat sweep at nonce 0 while the house holds
  nonce 0; an uncertain sweep resolved `paid` on a paused rail; a cancel of a stuck top-up, failed
  with its spender's gas; a credit removed after its sweep, and the refused-in-plant sweep after
  it; a reconciliation of ETH listing one unjournaled sweep gas entry.
- **`rehearsal_sepolia`:** a `launch` with `pilot_rules` and the Sepolia set, a tUSDT token, the
  same journey in short, every transaction with chain id 11,155,111.

`record_lines_mainnet.json` is regenerated with the changed fields (`index`, `gas`) in S1's tests
commit.

**Named checks** added to `check/journal_lines.py`, each refused by one planted journal in
`check/journal_lines_selftest.py`:

| Check | A plant it refuses |
| --- | --- |
| `pilot_rules launches only the rehearsal rail sets` | `pilot_rules` with the mainnet rails |
| `the chain id is the rail network's` | chain id 1 in the rehearsal; 11,155,111 in mainnet |
| `the token is the rail's` | a sweep `to` Tether in the rehearsal |
| `an Ethereum deposit address takes the network's next index from 1` | index 0; index 3 after 1 |
| `an Ethereum house address has index 0 on both rails` | index 1; the ETH record missing at a sweep |
| `a sweep's source is a bound deposit address on its rail` | a source no account holds |
| `a sweep is at most its source's sweepable amount` | 2 USDT swept from 1 credited |
| `a top-up pays a seat address of its network within the cap` | an outside destination; 10^16 + 1 wei |
| `a sweep's send waits for its open top-up` | send authorized while the top-up is `sending` |
| `a house operation's transaction pays only our own address` | sweep `data` to the owner's wallet |
| `a nonce is reserved per sender` | top-up at a nonce a live withdrawal holds; also the taken plant of a seat at the house's nonce |
| `a send's nonce is above the sender's consumed nonces` | a send at a completed nonce |
| `network_fee is gas used times effective price, within the bound` | product off by 1 wei; used above the limit |
| `a failed execution keeps the hold and kills its nonce` | a balance block returning the hold |
| `a reopening returns exactly what it booked, once` | a reopened sweep completion returning 2 × gas |
| `house operations move no principal` | a sweep completion debiting the USDT house |
| `reconciliation lists house operations' gas, never their principal` | a sweep's amount in the USDT entry |
| `a pilot-rules kind is refused in a test journal` | `sweep_requested` in the certification shape |
| `a pilot-rules deposit address carries both operators' signatures` | one signature; a reused nonce |
| `an Ethereum preparation's signer is the operation's sender` | a sweep signed by the house key; a top-up signed by a seat key |
| `a failure proof counts each spender's gas once` | one cancel listed under a send and a bump, its gas summed twice |
| `a failure proof names attempts killed by a failed execution or a not_paid resolution` | a failure whose proof omits an attempt dead by either |
| `a reopened failed execution re-reserves its nonce in every state` | a later operation's send at that nonce after the reopening |

## 8. Build or buy

Searched 2026-12-04. Sweeping and gas top-ups are a common custody pattern (Fireblocks Gas Station,
Dfns deposit sweeping, Cobo and Safeheron auto-sweep, Turnkey's sweeper example), but each is a
hosted service or an Ethers.js example, and none journals or reconciles the bookkeeping, which is
this plan's whole content. So the records are ours, and every piece they rest on is a standard or
code already in the repo:

| Part | Uses |
| --- | --- |
| Transaction bytes | EIP-1559 type 2 and RLP, already parsed by `fbx_journal::ethereum_transaction` (`transaction.rs:209-283`) and `ethereum_tx` (`check/journal_lines.py:342`). Reused; the chain id becomes a parameter instead of the constant at `transaction.rs:253` |
| Hashes | Keccak-256 from RustCrypto `sha3` (`transaction.rs:3`) and the checker's own (`check/journal_lines.py:234`). Reused |
| Token call | EIP-20 `transfer(address,uint256)`, selector `a9059cbb`, already built (`ledgers.rs:681`, `check/journal_lines.py:106`). Reused for sweeps |
| Actual gas | the receipt fields `gasUsed` and `effectiveGasPrice` of the Ethereum JSON-RPC spec (EIP-1559 defines the effective price). Grammar only; no code |
| Index | BIP 44 path with SLIP-44 coin type 60, as spec 1m fixes it. Grammar only |
| Sweep mechanism | plain EOAs, as spec 3b chose over sweeper contracts. Unchanged |
| Sender recovery (check 5a) | `k256` (RustCrypto, the same family as the `sha3` already used) in Rust, its `ecdsa::VerifyingKey::recover_from_prehash`; alloy-consensus and reth recover senders with it but bring the Alloy tree spec 3b ruled out. Python's standard library has no secp256k1, so the checker carries SEC 1 section 4.1.6 public key recovery in pure Python, as it carries RFC 8032 (`check/ed25519_rfc8032.py`), proved on signed transactions whose senders are known (anvil's fixed test accounts) |

## 9. Slices

Each slice commits its failing tests first, then the code (brief rule). A refusal test is red
on main for the intended reason, not because the kind is unknown: each one first runs its valid
control (the same journal without the planted fault) and asserts it is taken, then asserts the
plant is refused with the named check's exact reason text. On main the control is refused, so the
test fails at its control; after the slice, a wrong build that drops the rule fails at the plant.
Tests that check a money move assert the exact `balance` records against the vectors. "Wrong builds" are the mutations a reviewer applies to
the slice's code; each must turn at least one named test red.

| Slice | Builds | Tests (outcome-named) | Wrong builds to try | Days |
| --- | --- | --- | --- | --- |
| S0 | Spec text into 1c section 4 to 7 and 1o section 3; line checker, selftest plants, `record_lines_pilot_eth.json`, encoding-4 schema and `.hex`. Python only | the named checks of section 7; `python3 -I check/journal_lines.py` all PASS; `python3 -I check/journal_lines_selftest.py` exit 0 | each plant of section 7 taken | 5 |
| S1 | Rust lines for the new kinds and changed fields; the rehearsal launch | `pilot_eth_lines_round_trip_exactly`, `pilot_kinds_are_refused_in_a_test_journal`, `rehearsal_launch_takes_only_its_rail_sets` | accept `pilot_rules` on test rails; drop `gas` from a Bitcoin-null check | 2 |
| S2 | Indices, signed seat addresses, house pair, chain id and token from the rail, per-sender nonces, sender recovery | `a_seat_address_needs_both_operator_signatures`, `a_preparation_signed_by_the_wrong_key_is_refused`, `ethereum_deposit_addresses_take_the_next_index`, `a_house_operation_waits_for_both_house_records`, `a_mainnet_transaction_with_a_test_chain_id_is_refused`, `rehearsal_transactions_use_the_rail_token`, `nonces_are_reserved_per_sender_not_per_network` (today refused: `ledgers.rs:1563-1583`) | reserve by network alone; by sender alone across networks; accept index 0; skip the signer check for cancels | 3 |
| S3 | Sweep and top-up requests, their terms, sweepable, the cap, no principal | `a_sweep_moves_no_ledger_principal`, `a_sweep_beyond_its_sweepable_amount_is_refused`, `a_top_up_to_an_outside_address_is_refused`, `a_top_up_above_the_cap_is_refused`, `a_sweep_waits_for_its_top_up`, `a_sweep_paying_anyone_but_the_house_is_refused`, `a_sweep_cancel_self_sends_from_its_source` (today refused: `ledgers.rs:1515-1524`) | debit the USDT house on a sweep completion; debit the ETH house by amount plus gas on a top-up; count a sweep in O; let a cancel pay the house from a seat | 3 |
| S4 | Actual gas, failed executions, resolutions of any operation, the cancel of a house operation and its resolution, reorg reversals, removal after sweep, reconciliation, the checker's per-source top-up cap | `a_completion_books_actual_gas_not_the_bound` (today the bound: `ledgers.rs:611-626`), `a_failed_execution_keeps_the_hold_and_frees_the_nonce`, `a_reorged_failed_execution_returns_its_gas_once`, `a_reorged_sweep_reopens_and_recompletes_once`, `an_uncertain_sweep_needs_two_operators_on_a_paused_rail`, `a_removed_credit_stops_further_sweeps_from_its_address`, `a_reorged_failed_execution_under_a_failure_restores_the_hold`, `reconciliation_counts_house_gas_not_principal` | release the hold on a failed execution; keep its nonce live; return gas twice on a reopening; book the bound; let a sweep from a negative sweepable through; sum a shared spender's gas twice; leave a revived nonce free after a failure | 3 |
| S5 | Encoding 4 additions, restore checks, replay from launch and from a snapshot | `house_operations_survive_restart_and_snapshot`, `a_snapshot_with_a_wrong_sweepable_or_nonce_is_refused` | omit `sender_nonces`; restore executions as live after their reopening | 2 |
| S6 | Internal API routes and reads (spec 1o) | `the_custody_listener_routes_sweeps_top_ups_and_failed_executions`, `a_stale_index_is_refused_and_read_again`, `watch_lists_house_operations_and_failed_executions` | route `sweep` on the operator listener; answer a different-body repeat with the first | 2 |
| R | Rehearsal on Sepolia through the custody listener with a test device: deposit, top-up, sweep, withdraw, a replacement, a cancel, a reconciliation | the journey record; its journal passes `check/journal_lines.py` | none (evidence run) | 2 |

**S0 build choices (2026-12-04).** Three points of this plan meet the code differently from how
the text reads; each choice below cannot lose or strand money, because no pilot-rules journal
exists and G5 waits for S6.

- **The old mainnet vectors until S1.** S0 changes no Rust, so `record_lines_mainnet.json` keeps
  its 1m form until S1's tests commit regenerates it. Until then `check/journal_lines.py` checks
  that file (its third argument) under 1c and 1m alone, and every other journal, the new
  `record_lines_pilot_eth.json` (its fifth argument) included, under this plan. S1 removes that
  exception in the same commit that regenerates the file, so from S1 a mainnet journal is always
  checked under this plan. The rule cannot be read from a journal, only from the file slot, so
  the exception must not outlive S1.
- **Encoding 4 until S5.** The `pilot` map's four new keys are taken only all together (section 5's
  order). A map without them stays the 1m form that the Rust encoder writes today; S5 makes them
  required when the Rust encoder writes them.
- **The plant "one signature" on a seat address.** A `deposit_address` with one signature fails
  the `operators` grammar (two signatures, rising) before any named check runs, as a 1m
  `house_address` does. So the named check's plant is one operator's signature beside a stranger
  key's, and a reused nonce; the one-signature line is refused by the grammar check.

**S1 build choices (2026-12-05).**

- **The old mainnet vectors stay until the writer writes the new form.** The writer's replay
  writes every record again and compares it with the journal's (`crates/fbx-server/src/replay.rs`,
  `same(records, i, &tx.records)`). A `record_lines_mainnet.json` with seat addresses' `index`,
  `nonce` and `operators`, completions' `gas` and resolutions' `gas` and `network_fee` would fail
  every writer and API test that replays it until the writer writes those fields: S2 (seat
  addresses and house indices), S4 (gas) and S6 (the `address` call with signatures). So S1 parses
  every pilot-rules line and the S0 exception for that one file stands; the slice whose writer
  first writes a field regenerates the file with it in its tests commit, and S4's tests commit
  regenerates it in the whole pilot-rules form and removes the exception. Tried on this branch:
  the regenerated file and its three snapshot fixtures pass `check/journal_lines.py` with the
  exception removed, so the oracle side is ready; only the writer is not. No money can move in
  the meantime: the writer launches no mainnet journal (`launch_terms.rs`) and G5 waits for S6.
  The two cannot coexist by accident: `check/journal_lines.py` states the exception as
  `LEGACY_MAINNET_FILE = True`, and `fbx-api`'s test
  `the_oracles_old_mainnet_form_and_a_launchable_mainnet_never_coexist` fails while it is `True`
  unless the launch path still refuses a mainnet journal's terms; S4 sets it `False`.
- **The writer refuses every plan 1zr record and every rehearsal launch until the slice that
  books it** (S2 for the rehearsal journal, S3 for sweeps and top-ups, S4 for failed executions
  and gas), naming the reason, in test and mainnet journals alike.
- **A house account on an attempt kind.** The record grammar now takes a user or a house ledger
  on the attempt kinds, because a house operation's records name its house (section 4); a
  record naming a house and no house operation of that house is the writer's refusal, as before.
- **The database's `record_kind`** gains the three new kinds in the slice whose writer first
  writes one (S3), as 1c's migration did for its kinds.

**S2 build choices (2026-12-05).**

- **A staged mainnet form (owner's ruling, 2026-12-05).** The writer's replay writes every record
  again and compares it (`replay.rs`, `same`), so once S2's writer writes seat addresses with
  `index`, `nonce` and `operators`, `record_lines_mainnet.json` must carry them; but S1's old form
  refused them. So `check/journal_lines.py` replaces `LEGACY_MAINNET_FILE` with
  `MAINNET_FILE_STAGE`, one of `STAGES = ("S1", "S2", "final")`, and checks the mainnet vectors
  (its third argument) at that stage; every other journal is checked at `final`. At each stage
  exactly one form is valid:
  - `S1`: 1c and 1m only; S2's fields are refused (`has exactly its fields`).
  - `S2`: S2's fields and checks are required: a seat address's `index`, `nonce` and both
    operators' signatures, a house address's `index`, the chain id and token from the rail,
    nonces per sender and above the sender's consumed nonces, and the signer of every Ethereum
    preparation. The gas form is refused: a completion, paid-twice record or resolution keeps
    1c's fields and its prepared `network_fee`, a failure's spenders carry no `gas`, and the
    three new kinds and a house account on an attempt kind are refused by the named check
    `a staged mainnet journal holds only the forms its stage has reached`.
  - `final`: every rule of this plan, as `record_lines_pilot_eth.json` is checked today.

  S3 adds kinds the mainnet vectors do not hold and changes none of their lines, so it keeps
  `S2`; S4 sets `final` and regenerates the file with `gas` in its tests commit. The selftest
  writes the mainnet journal in each stage's form and requires each stage to take its own form and
  refuse the forms before and after it, by the named check. The Rust writer takes one form at a
  time: from S2 it refuses an unsigned or unindexed seat address and an unindexed house address in
  a pilot-rules journal, and it refuses `gas` until S4 (S1's refusal, unchanged).
- **The guard against coexistence widens.** `fbx-api`'s test
  `the_oracles_staged_mainnet_form_and_a_launchable_pilot_journal_never_coexist` (S1's test,
  renamed) reads `MAINNET_FILE_STAGE` and, at any stage short of `final`, requires the launch path
  to refuse a mainnet journal's terms and a rehearsal journal's terms alike.
- **The mainnet vectors' Ethereum house is anvil's account 0.** Sender recovery (check 5a) needs
  a preparation signed by a known key, so the generator's house address on `ethereum` becomes
  `0xf39f…2266` and its USDT preparation is signed by that key (RFC 6979, as the pilot-eth
  vectors). The three snapshot fixtures follow the regenerated file.
- **Signer recovery uses libsecp256k1, already in the tree.** `fbx-journal` depends on `bitcoin`
  0.32, whose default feature `secp-recovery` enables `secp256k1`'s `recovery` (Bitcoin Core's
  C library), measured with
  `grep -n 'secp-recovery' ~/.cargo/registry/src/*/bitcoin-0.32.102/Cargo.toml`. So no `k256`
  (section 8's first choice) is added: no new crate, no second secp256k1 implementation, and
  `cargo deny`'s one-version rule is untouched. The checker keeps its pure-Python SEC 1 recovery,
  so the two sides are independent implementations, and the vectors' signatures come from the
  Python side.
- **The next index needs no new snapshot state.** On an Ethereum network the indices run 1, 2, 3
  with no gap, one per account, and a binding is never removed, so the next index is one past the
  number of the network's bound seat addresses. The writer derives it from its bindings, which
  encoding 4 already restores; S5's `indices` must equal that count.
- **Seat addresses enter only signed.** In a pilot-rules journal the writer takes a
  `deposit_address` only with its index and both operators' signatures (tag
  `fbx-deposit-address-v1`, bound to the launch hash and the generation as every signed mainnet
  kind), and its nonce joins the shared nonce set. The record's account is outside its body, so
  the signed bytes carry it: tag, launch hash, generation, then the account's 32 hex digits,
  then the body without `operators`; a signature made for one seat does not bind an address to
  another (Codex review round 1). The restore history books a seat address only after the
  writer's own address checks, so a snapshot cannot restore a binding replay refuses. The
  unsigned `address` call is refused there; S6 adds the call with signatures.
- **Per-sender nonces before there is a second sender.** In S2 every Ethereum operation is a
  withdrawal, whose sender is the house address of its rail, and a network has one house address
  (`ledgers.rs`, `add_mainnet_house_address`). So reservation by (network, sender) cannot differ
  from reservation by network in a journal until S3 adds a seat as sender. S2 builds the keyed
  reservation and the consumed-nonce rule (a `send` above every nonce its sender consumed by a
  live completion, paid-twice record, resolution or failure spender of ours), and the test
  `nonces_are_reserved_per_sender_not_per_network` drives the writer's `authorize` with fixture
  house addresses, as the module's other nonce tests do; the same test drives the consumed-nonce
  rule.
- **The rehearsal journal stays refused until its snapshot exists.** The writer's pilot rules now
  read the chain id from the rail's network and the token from the rail (section 3), for mainnet
  and rehearsal terms alike, and the tests drive them with ledgers started from the rehearsal
  vectors' terms. But a rehearsal journal's snapshot has no `pilot` map until S5
  (`check/snapshot_encoding_4.py` requires it exactly for mainnet rails), and a restore without it
  would replay differently from the journal; and the Bitcoin `tb` and `bcrt` forms are not built.
  So the writer still refuses to launch or replay a rehearsal journal, now naming S5.
- **The house pair before a house operation.** A `sweep_requested` or `top_up_requested` is
  refused with `a house operation waits for both house records` until both house records of its
  network are journaled; with both, it is still refused as waiting for S3.

**S3 build choices (2026-12-05).**

- **A house operation rides the withdrawal map.** It needs the same attempts, nonces, broadcasts,
  completions and liveness, and its `id` shares their sequence-number space, so the writer keeps
  it in the same map with a kind (`sweep` or `top_up`) and, for a sweep, its `source`; a top-up
  keeps the `sweep` it serves. `held` is 0, because no user's money is held, and its `account` is
  the house of section 4. Nothing is serialised: a snapshot of a pilot-rules journal that holds a
  house operation is refused until S5 writes section 5's `pilot` map. No journal can reach that
  snapshot: a mainnet journal may not launch (S2's refusal) and a rehearsal journal is refused
  (S5), so the refusal cannot strand a running journal.
- **S3 books 1c's completion form; S4 books actual gas.** Section 4 gives a completion `gas` on
  an Ethereum rail, and S1's grammar requires it there, but S2's stage refuses `gas` until S4. So
  S3 books a house operation's completion in 1c's form: no `gas`, and `network_fee` equal to the
  attempt's prepared bound. S4 replaces that with the product of gas used and effective price.
  The completion's money is already final in S3: only the ETH house pays the fee and no principal
  moves.
- **Everything else that ends or undoes an operation waits for S4 (a reading that cannot lose
  money).** The plan's text twice names the paid-twice record and the resolution: once as booked
  in 1c's form in S3, once as waiting for S4, and S4's test list holds the uncertain sweep and the
  reorged sweep. The paid-twice path takes the record's `amount` from the account's engine
  balance as a user's principal (`book.rs`, `pay_twice`), which for a house ledger would book
  principal that section 4 says never moves, and a `paid` resolution needs the attempt's actual
  gas. So S3 refuses a house operation's paid-twice record, resolution, failure
  (`withdrawal_failed`), reopening and `attempt_execution_failed` with `a plan 1zr record waits
  for that plan's later slices`, so no journal can book a failure's fee, a reversal or a second
  payment before the slice that reads the chain's receipts. A house operation that ends in S3
  ends by its completion; one that cannot is left open.
- **The per-sender rule is tested with a real second sender.** S2 could only drive it with
  fixture house addresses. In the pilot-eth vectors the first sweep is signed by seat 1 at
  nonce 0 and the top-up by the house at nonce 0, and a later sweep by seat 1 at nonce 1 while
  the house holds nonce 1 (lines 46-49): replay takes both, and a plant that moves the house's
  nonce to the seat is refused, so S3's test drives `a nonce is reserved per sender` through
  real preparations.
- **House operations' `client_id`s are one space.** A sweep and a top-up name no user account,
  so the key cannot be an account's; the writer keeps one map from `client_id` to the record's
  position, shared by both kinds, as section 4's key column says. A replay that meets a second
  record with a seen `client_id` refuses it; answering an equal repeat is the request call's,
  which S6 adds.
- **What a request counts and where it stops.** A sweep's sweepable amount and a sweep's top-up
  cap count an operation once while it is open (requested, sending or in flight) and once per
  live completion; a paid-twice record or a `paid` resolution cannot count before S4 books
  them. A request is refused while its own rail is paused, so a paused USDT rail still takes a
  top-up. A top-up names an open sweep whose source is its destination, which also proves the
  destination a bound seat address of the sweep's network. A request carries no signature: the
  writer books it without the operators' signatures, as it books `attempt_authorized`. A house
  operation's preparation needs no active owner wallet, since every destination it may pay is an
  address of ours.
- **The three kinds reach the database in S3.** `record_kind` gains `sweep_requested`,
  `top_up_requested` and `attempt_execution_failed` in migration `V21`, and `fbx_append` is
  redefined to know them as format-2 kinds, so a format-1 line naming one is refused as a
  format-2 kind, as 1c's migration did for its kinds.

**S3 review conditions (2026-12-07).** An independent review of the S3 slice found no blocker and
five conditions; each is built as follows, tests first.

- **The top-up cap is per source address, not per sweep.** A sweep can be one base unit, so a cap
  per sweep let many open sweeps from one seat address each draw 0.01 ETH, and no record can move
  that ETH back from the seat. The writer now counts, for a top-up of `destination`, every top-up
  of any sweep whose source is `destination` (open, or with a live completion, each counted once
  per live record), less the `network_fee` of every live completion of a sweep from that source,
  because a completed sweep spent that much of the seat's gas. The top-up's `amount` plus that
  outstanding sum is at most the cap, 10^16 wei. A seat address that has taken the cap and spent
  none of it gets no more; each completed sweep frees what it paid. Two seat addresses are
  independent. This is computed from state the writer already keeps (the operations' `operation`,
  `amount`, `completions` and `network_fee`), with no new record kind and no format change. S3
  books a completion's fee as the prepared bound, which is at least the gas used, so until S4 the
  sum can be lower than the ETH the seat holds by the difference between bound and use; S4 books
  the gas used and a failed execution's gas, and nets both. The writer enforces both
  caps: the per-source outstanding sum above and, as check 2 states it, a top-up's `amount` plus
  every other top-up of the same sweep that is open or has a live completion at most the cap.
  The per-source rule is the stricter writer rule: the independent checker
  (`check/journal_lines.py`) still states only the per-sweep form, so the writer accepts a subset
  of what the checker accepts and a journal the writer books always passes it. The checker
  takes the per-source form in S4, with the gas that makes it exact. The minimum-sweep alternative is not built: the cap is computable, and a
  minimum would leave a seat's last dust unsweepable.
- **A house operation's cancel is refused until S4.** Section 9's S3 row names
  `a_sweep_cancel_self_sends_from_its_source`, so the plan does call for the cancel's terms in S3;
  but a cancel closes an operation only by a `paid: false` resolution, which waits for S4 with the
  rest of what ends an operation (S3 build choices above). A cancel started in S3 could never be
  closed, and an operation with a live cancel and no way to end would stay open and hold its
  source's sweepable amount for good. The reading that cannot strand funds: the writer checks a
  cancel's terms as before (a cancel to anywhere but the operation's sender is refused as paying
  an address that is not ours) and then refuses a cancel that meets them, naming
  `a house operation's cancel waits for plan 1zr's slice S4`. A stuck sweep or top-up that is
  never mined can still end by a `bump` and its completion. One that is mined but reverts
  cannot end in S3, since an execution failure is refused until S4 (`refuse_house_until_s4`); it
  stays open. That is acceptable only because no pilot-rules journal can launch before S6. The two plants that reach a cancel's preparation (a cancel
  signed by the wrong key, a cancel transaction paying the house) cannot run until the cancel is
  taken; they return in S4 with the resolution that closes it.
- **S5 must not merge before S4.** S5 lets a snapshot hold a house operation (section 5). That is
  safe only when every operation can end, which is S4's resolution and failed execution. S4 is
  therefore a precondition of S5, and a reviewer of S5 checks that S4 is on main.
- **The writer itself launches no pilot-rules journal.** Until now the refusal lived in
  `crates/fbx-api/src/launch_terms.rs` (the setting) and, for a rehearsal journal, in
  `check_pilot_launch`. The writer's launch from an empty journal (`Writer::start_format_2` and its
  stamped form) now refuses any terms with pilot rules, a mainnet or a rehearsal journal,
  naming `a pilot-rules journal cannot launch until plan 1zr's slice S6`. Replay of a journal that
  already exists is not a launch and is unchanged, since the slice tests replay pilot-eth journals
  through the writer. The staged-format guard test
  `the_oracles_staged_mainnet_form_and_a_launchable_pilot_journal_never_coexist` now also requires
  the writer's refusal, for the mainnet launch and each rehearsal set, at every stage short of
  `final`. Gate G5 (the mainnet launch path) removes the refusal, with the setting's; S6 only
  lets the custody listener bind addresses with signatures (S6 build plan, "Launch scope").
- **A top-up's network is its sweep's network.** `top_up_terms` refuses a top-up whose rail's
  network is not the network of the sweep it names. A journal holds one network's house pair, so
  no journal reaches this today; the check is the rule's own statement and is tested by changing
  the sweep's rail in the writer's state.
- **A migration may be reviewed instead of grandfathered.** `check/migrations_additive.py` lists
  `V21` no longer as grandfathered but as a reviewed exception: the migration, the statement kinds
  it may hold (an `INSERT` into `record_kind` and a replacement of `fbx_append`), the reason, and
  the SHA-256 of the file. A changed file, an added statement of another kind, or another
  migration that redefines a function fails. Existing grandfathered entries are unchanged.

**S4 build choices, forward transitions (queue slice 13, 2026-12-18).** S4 is built in two
parts: slice 13 books what moves an operation forward (actual gas, failed executions, a house
operation's cancel and failure, reconciliation); slice 14 books the reversals and resolutions and
moves `MAINNET_FILE_STAGE` to `final`.

- **The snapshot hold, and what lifts it.** S3 already refuses a snapshot of a journal that holds
  a house operation "until S5 writes section 5's `pilot` map" (line 531 above). Section 5 also
  puts the receipt `gas` of completions and the failed executions into that map, which encoding 4
  does not carry today. So the writer refuses a snapshot, in encoding 4 and 5 alike, while the
  journal holds a house operation or any record booked from a receipt's gas (a completion with
  `gas`, an `attempt_execution_failed`, a failure whose spenders carry `gas`). S5 (queue slice 15,
  "lift the snapshot refusals") lifts both holds when it writes those fields. The hold is allowed
  for the reason line 531 gives: no journal can reach it before S6, because the writer launches no
  pilot-rules journal (line 620; `the_writer_launches_no_pilot_rules_journal`). The hold never
  stops a writer: a refused snapshot leaves the writer running and writes nothing, and a start
  then replays from the launch, as plan 1zs's slice 15 hold of unprepared authorizations does. A
  restore applies the same predicate to the state it rebuilds, so a restore never takes a state
  the writer would not snapshot.
- **No journal holds an S3 completion followed by a snapshot.** S3's writer refused that snapshot
  (the house-operation hold above), and S3's completion of a house operation at its prepared bound
  is now refused on an Ethereum rail of a pilot-rules journal, which must carry `gas` (check 6).
  A replay of a journal holding either fails with that named refusal.
- **A failure proof names the attempts a failed execution killed** (section 4, changed kinds):
  every authorized `send` or `bump` at the nonce of a live failed execution, with that
  execution's own transaction and block as its one spender and `gas` null (already booked). A
  proof that omits one is refused. The same rule for a `not_paid` resolution waits for slice 14,
  which books resolutions of house operations; until then 1c's form stands for resolutions.
- **The sweep-cancel sender gate** (funding review, 001m section 3). A sweep's cancel is signed
  and paid by the seat, so its preparation is refused unless the seat's ETH as the journal records
  it covers the cancel's own prepared fee: every live completion of a top-up paying the seat adds
  the top-up's amount, and every live completion, failed execution and failure of a sweep from the
  seat takes off its network fee. No house balance is checked for it. The writer and
  `check/journal_lines.py` both state it, and a test runs the same journal through both at exact
  cover and 1 wei short.

**S4 build choices, reversals and resolutions (queue slice 14, 2026-12-19).**

- **A reopened failed execution** keeps what check 9 needs: each `attempt_execution_failed`
  holds the operation's state it replaced and the operation's touch count at it, so its
  reopening returns that state only when no later record named the operation, as 1c's undo of
  a resolution does. Its gas returns once; a withdrawal's hold does not move. Its attempts and
  their nonce are live again in every state, `completed` and `failed` included, and another
  operation of the sender is refused that nonce with the named check `a reopened failed
  execution re-reserves its nonce in every state`, in the writer and the checker alike. A
  re-included revert takes the next occurrence.
- **Resolutions in plan 1zr's form** (check 8) name any operation on an Ethereum rail, carry
  the receipt's gas within the attempt's terms, and book that fee: `paid` as a completion,
  `not_paid` as a failed execution. On an Ethereum rail of a pilot-rules journal that is the
  only form the writer and the checker take (section 4); record format 2's form is refused
  beside any record, so no Ethereum resolution can charge its bound. An `ambiguous`
  withdrawal's resolution (plan 1zo) with a receipt is checked the same way: `paid` books the
  receipt's fee, not the bound, and `not_paid` books it beside the failure's fee, refused when
  that failure already charged the attempt's own transaction, so each gas is booked once. A
  Bitcoin resolution keeps record format 2's form until the owner answers open question 5.
- **A `not_paid` resolution's killed attempts** join the failure proof rule slice 13 built: a
  proof names every send or bump at the resolved nonce, with the resolved attempt's own
  transaction in the resolution's block as its one spender and `gas` null.
- **A house operation's paid-twice record** moves its gas only. In a pilot-rules journal an
  Ethereum paid-twice record carries its gas, as slice 13 did for completions; a reopening that
  reverses a live paid-twice record writes the completion of that attempt in plan 1zr's form
  with the paid-twice record's gas.
- **Bitcoin receipts in plan 1zr's form** carry `gas` null and book the prepared fee, a
  completion and a paid-twice record alike, and that is the one Bitcoin form a pilot-rules
  journal takes: the writer's own completion and paid-twice calls write it, and a reopening
  that completes a second payment in place writes it by the rail, not by whether gas was kept.
  Gas on a Bitcoin receipt, and a Bitcoin failure whose spenders carry gas, are refused by the
  checks that name them.
- **What a seat holds and spends.** The sweepable amount and both top-up caps count a live
  paid-twice record of a sweep or top-up as checks 1 and 2 state. A seat's gas, which the
  sweep-cancel gate and the per-source cap net, is every live completion, paid-twice record,
  failed execution, `not_paid` resolution and failure of its sweeps; a top-up's live
  paid-twice record adds its amount to the seat. The checker now states the per-source cap
  (S3 review conditions) with the same netting, and a test runs the same journals through
  both at the cap and 1 wei past it.
- **The snapshot hold grows, and a restore sees it.** A resolution whose receipt fee is below
  its prepared bound, an `ambiguous` withdrawal's resolution with a receipt, and a paid-twice
  record's gas join the receipt gas the writer holds a snapshot for until S5: encoding 4
  restores a resolution only at its bound (`crates/fbx-server/src/encoding4.rs`, "resolution
  fee differs from prepared attempt"). A resolution at its bound is not held: its gas used is
  then the attempt's gas limit and its price the max fee, so encoding 4 loses nothing. A
  restore books the journal's history up to the cut with the writer's functions, a plan 1zr
  resolution and a Bitcoin receipt with null gas among them, and takes the failed executions,
  receipt gas and gas failures that history holds, so `snapshot_hold` judges the same state
  the writer's does. Slice 13's hold had no hole: its restore refused every plan 1zr record
  before the cut by name, but its `snapshot_hold` call saw empty maps.
- **`MAINNET_FILE_STAGE` is `final`.** `record_lines_mainnet.json` is regenerated with the
  Bitcoin completion's `gas` null and the resolution's gas at its bound
  (`python3 -I check/journal_lines_selftest.py --write-mainnet`); the record-48 snapshot
  fixture takes the new head hash and `check/snapshot_encoding_4.py` writes its `.hex` again.
  The checker picks a resolution's form by its operation's rail, so every journal checks at
  `final`, and the staged forms remain only as the selftest's test of the mainnet file.

**S5 is built in parts (queue slice 15, 2026-12-19).** Part 1 (plan 1zs section 4, "Slice
15, part 1") makes plan 1zs's key group of the `pilot` map required and lifts plan 1zs's holds;
this plan's four keys stay all or none and are taken only beside that group. Part 2a flips plan
1zs's deposit-day switch for mainnet journals. Part 2b builds the `tb` and `bcrt` address forms
that section 3 names and the S2 build choices left unbuilt, then lifts the rehearsal refusal at
replay and at snapshot (the refusal names part 2b until then); its plan is plan 1zs section 4,
"Slice 15, part 2b", which also makes the writer, the decoder and both oracles refuse every rail
token as an address, as the line checker does, and leaves the launch refusal for S6. Part 3 writes the four keys from
the Rust encoder, lifts the S3 and S4 holds (a house operation, a record booked from a receipt's
gas) and runs S5's tests, `house_operations_survive_restart_and_snapshot` and
`a_snapshot_with_a_wrong_sweepable_or_nonce_is_refused`. Until part 3 those holds stand as
stated above.

**Slice S6 build plan (queue slice 16, 2026-12-21; revised after Codex review rounds 1 and 2).**
Class A. Base: `origin/main` fe204aa8, where the writer books every plan 1zr record on replay but
no custody call writes one: the writer has no request, failed-execution or receipt-gas call
(`Book::receipt` is reached only from `replay.rs:415`), `Book::signed_address` only from
`replay.rs:403`, and `Writer::completed` refuses an Ethereum completion of a pilot-rules journal
for want of gas (`book.rs:1591`). Fenced: section 4's lease check, 409 `lease`, after the 400s.
A writer refusal is 409 `refused` with its reason and writes nothing. Each row's checks and write
run in the service task's one turn: one `Command` (`CustodySweepAnswer`, `CustodyTopUpAnswer`,
`CustodyExecutionFailedAnswer`, as `CustodyAddressAnswer` today), and lookup and write inside one
`Writer::custody_call` closure, so no other command falls between them.

1. `POST /internal/v1/sweep {rail, source, amount, client_id}`, custody only, fenced. Answer
   `{position, first}`. The repeat is matched first, inside `Book::house_request` (new, in
   `custody_call`): a `client_id` that `house_client_ids` holds answers that position with
   `first` false when the journaled operation has the same kind, rail, source and amount, even
   while the rail is paused; any other value, or the other kind, is refused (`a house
   operation's client_id a journaled one already holds`). `house_client_ids` holds each record's
   real position after replay and after a restore (plan 1zs, "B as built" 8). Then the S3
   refusals unchanged (house pair, paused, bound source, sweepable), then `Book::pilot_inventory`
   writes it. A journal without pilot rules: 409 (`pilot records require a pilot-rules
   journal`). Tests 1 and 4. Wrong builds: answer a different-amount, different-source or
   other-kind repeat with the first record; look the client id up outside `custody_call`.
2. `POST /internal/v1/top_up {rail, destination, amount, client_id, sweep}`: as row 1, the repeat
   comparing rail, destination, amount and sweep, in row 1's one `client_id` space. The ETH rail
   takes no `address`; the destination is the seat's one USDT binding on the network. Test 1: a
   top-up to the index-1 seat on the ETH rail is taken, `address` on the ETH rail is refused and
   the next index stays 3. Wrong build: give the ETH rail its own binding and index.
3. `POST /internal/v1/execution_failed {id, attempt, txid, block, gas}`, fenced. Answer
   `{position, first, occurrence}`. Repeat: check 7's. **Refused while the operation's rail is
   paused** (decided by the overseer, 2026-12-21; the owner is told and may reverse): a paused
   rail is where only both operators end an attempt (check 8). A stricter writer rule, so every
   journal the writer books still passes the line checker; it lives in the new
   `Writer::execution_failed`, which takes the occurrence from `Ledgers::execution_check` and
   builds the record (new `zr_execution`). Tests 1 and 1b. Wrong build: book it on a paused rail.
4. `completed` and `paid_twice` gain `gas {effective_price, used}` (plan 1zr's grammar, `used` at
   least `GAS_FLOOR`, price at least 1), present-only like `credit`'s `origin`: on a journal
   without pilot rules a body with `gas` is 400, before the lease. In a pilot-rules journal the
   writer refuses a missing gas on an Ethereum rail (`GAS_NEEDED`, `PAID_GAS_NEEDED`), gas on a
   Bitcoin rail, `used` above the prepared gas limit, a price above the prepared max fee, and a
   `network_fee` that is not their product. Their product is then at most the prepared bound, so
   no separate bound refusal can be reached. Writer: new `Writer::completed_with_gas` and
   `paid_twice_with_gas` over `complete_gas_check` and `paid_twice_gas_check`, the records built
   by `zr_completion` and `zr_paid_twice`. Repeat: the live record with the same fields and gas.
   Tests 1, 1b and 3b. Wrong builds: book the bound; drop `gas` from the record; skip the limit.
5. `failed`: on an Ethereum rail of a pilot-rules journal each proof spender takes `gas` (gas for
   our attempt whose gas no live record booked, null otherwise), as section 4's changed kinds
   give the record. Section 6 is amended to say so below; without it `failed` writes no Ethereum
   failure (`FAIL_GAS_NEEDED`, `book.rs:2003`). Writer: new `Writer::failed_with_gas` over
   `fail_gas_check` and `write_failure`. Tests 1 and 3b. Wrong build: sum a shared spender twice.
6. `authorize`, `prepared`, `broadcast`, `sent`, `reopened`, `failure_reversed` and
   `paid_twice_reversed` with a house operation's `id`: no shape change; the writer's calls take
   one (house operations ride the withdrawal map, S3). Tests 1 and 1b drive each.
7. `GET address_requests?rail=` gains `index` in a pilot-rules journal: the next index of the
   rail's Ethereum network (new `Writer::next_seat_index`, the count `check_seat_index` makes),
   `null` on a Bitcoin rail; no field elsewhere. Test 2. Wrong build: count the Bitcoin seat too.
   No journal holds two Ethereum networks, so unit test `seat_indices_are_counted_per_ethereum_network`
   gives a ledger state a second network's binding, as S3 tested a top-up's network.
8. `POST address` in a pilot-rules journal takes `{account, rail, address, index, nonce,
   operators}`: all three new fields or none (some is 400; any on another journal is 400). New
   `Writer::signed_address(account, event)`: an account queued or bound, as `Writer::address`;
   bound, it reads the record at the binding's position and answers it with `first` false when
   the body is equal, refuses otherwise (today every second call is refused). Unbound:
   `Book::signed_address` (index, then both signatures, then the nonce set). Tests 1 and 2.
   Wrong builds: compare only the address on a repeat; skip the index; skip a signature.
9. **No custody credential settles an uncertain attempt.** The custody listener never routes
   `attempt_resolved`, and each new route builds its own kind from a typed request, never a
   caller-named kind (as `pilot_record`, `internal.rs:994`). Test 1c: the custody certificate on
   the operator resolution route (`internal.rs:188`) fails the handshake, the path on the custody
   listener is 404, and the operators' signed resolution of the same attempt is taken. Wrong
   builds: route `attempt_resolved` on custody; trust the custody CA on the operator listener.
10. `GET watch` and `GET withdrawals`, pilot-rules journals only (others keep their shape): each
   house operation gains `kind` (`sweep`, `top_up`), a sweep `source`, a top-up `sweep`, and a
   withdrawal keeps its shape byte for byte (as built: plan 1zo's fixture test pins it, so
   `withdrawal` is the absent kind and `gas` and `executions` appear only where they exist);
   outcomes and failure spenders gain `gas`; `watch` gains per operation `executions` `[{attempt,
   occurrence, txid, block, gas, network_fee, position, live}]` (`Ledgers::view_of`,
   `watch_answer`). Test 3. Wrong builds: a reopened execution listed live; no `kind`.
11. `PILOT_LAUNCH_LATER` stays; its text names gate G5 instead of S6, with the two tests that
   read it (`a_pilot_rules_launch_waits_only_for_slice_s6` renamed `..._for_gate_g5`).

**Custody outcomes on uncertain attempts.** Custody may report that a prepared transaction
confirmed; only both operators may declare that it will never confirm. Plan 1zo says so: from
`ambiguous` a completion of a prepared send or bump, or a relating failure, is taken, and only
both operators' `attempt_resolved` ends it otherwise, paused or not (1zo, "The rule" 3); a paused
rail keeps "the status of attempts in flight" and safety cancels (1m section 5). The line checker
holds the control "an ambiguous failure, then a completion" (`journal_lines_selftest.py:1729`); the
writer takes `Ambiguous` (`complete_gas_check`) but no Rust test drives it. Only both operators'
`rail_resumed` lifts a pause.

| Route | Sending | In flight | Ambiguous | Paused rail |
| --- | --- | --- | --- | --- |
| `completed` | taken | taken | taken: ends the ambiguous failure | as unpaused; the pause stays |
| `paid_twice` | refused: no live completion of another attempt | refused, same | refused, same: unreachable as taken, since `ambiguous` holds no live completion and a second payment needs one | as unpaused (taken on a paused rail from `completed`: test 1's second journey) |
| `failed`, proof relates | taken: releases the hold | taken, same | taken: next occurrence, releases the hold kept since the ambiguous report, once | as unpaused (safety cancels) |
| `failed`, proof does not relate | taken: moves nothing, `ambiguous` | taken, same | refused (1zo 3) | as unpaused |
| `execution_failed` | taken: a prepared send or bump (check 7); the hold stays | taken, same | refused: not sending or in flight | refused (row 3) |
| `reopened` | taken for a live failed execution or a live resolution of the attempt (check 9), else refused | taken, same | refused (1zo 3) | as unpaused |

A completion names a prepared send or bump of that operation by that attempt's own `txid`
(`prepared_final`, `receipt_final`). Row 3's pause refusal, stricter than 1m, stands as decided. Test 5, `custody_reports_confirmations_but_never_ends_an_uncertain_attempt`
(in process): withdrawal 36 of `rehearsal_sepolia` made ambiguous by a stranger's spender, then
`rail_pause` (`uncertain_send`): `paid_twice`, `execution_failed`, `reopened` and a non-relating
`failed` refused by name; on a copy, a relating `failed` taken (the hold released to available once); `completed` with
another attempt's txid and an unprepared txid refused, with its own txid taken (hold leaves, ETH
house down by the gas, `rail_state` still paused); then `paid_twice` of the other attempt and
`reopened` taken while paused, the reopening to `in_flight`. Writer test
`an_ambiguous_bitcoin_withdrawal_completes_on_its_prepared_txid_while_paused` on 1c's withdrawal
27 (`w27_ambiguous`, `tests/writer.rs:18228`). Test 1b adds the control of row 3 in `sending`: a
prepared send's failed execution before its `sent` is taken, the hold kept; and of `reopened`: a
live `not_paid` resolution (both vector operators, paused rail) of an `in_flight` sweep is
reopened by a reorg, its gas back once. Wrong builds: refuse a completion from `ambiguous`;
take another attempt's txid; lift the pause on a completion; take `reopened` from `ambiguous`.

**Review record.** Codex (`gpt-6.1-terra`, read-only), four rounds. Round 1, REWORK, five
findings, all taken: the client-id lookup inside one `custody_call` with race, restart, restore
and reorg tests (test 4); every new or changed route over the real listener (tests 1, 1c); gas at
the prepared bound (test 3b); a red test per wrong build (row 7's two-network claim rebutted and
confirmed); G5 owns the launch. Round 2, two: completion of an uncertain attempt (the table, from
1zo; test 5) and a shared spender as a control. Round 3, two cells: a relating failure from
`ambiguous` releases the kept hold; `execution_failed` in `sending`. Round 4, one cell:
`reopened` follows check 9 in full. At the four-round cap the overseer accepted the plan with
that amendment (2026-12-21); the hold movements were confirmed.

**Custody gas** is unchecked by replay (section 4): custody can overstate it up to each attempt's
bound, paid by the ETH house until reconciliation pauses the rail. Test 3b tests that bound.

**Tests.** All replay `record_lines_pilot_eth.json` through the writer, as `exchange_on_fixture`
(`tests/binary.rs:6725`) and `pilot_writer` (`tests/http.rs`) do; written bodies are compared
with the vectors', fence and ids excepted; each plant has its valid control first and asserts the
named reason, head unchanged; money is asserted as the exact `balance` records.
- Test 1, `the_custody_listener_routes_sweeps_top_ups_and_failed_executions` (binary, real mTLS
  custody, operator and public listeners). Phase A, `rehearsal_sepolia` to record 18: records 19
  to 31 through the custody listener (sweep, top-up, attempts, completions with gas), every write
  repeated (same body answers, other body refused), each new path with a stale token (409
  `lease`) and on the operator and public listeners (404), record 13 resent to `address`
  (answers) and with another nonce (refused). Phase B, record 81, after one takeover to token 2:
  record 82 (`failed` with spender gas), 84 to 88 (`execution_failed`: valid, repeat, stale
  token, wrong listener), 90 (`reopened`), 92, a second reopening, a second send of sweep 68
  signed in the test by seat B's anvil key (dev dependencies `bitcoin` 0.32 and `sha3` 0.12,
  already in the tree), `completed`, then attempt 1 as `paid_twice` with gas; then
  `rail_pause` (`uncertain_send`) and `execution_failed` refused while paused.
- Test 1b, `a_failed_execution_a_reopening_and_a_second_payment_carry_their_gas` (in process,
  `ManualClock`): phase B's journey with every repeat and collision, where takeovers are free.
- Test 1c, `a_custody_credential_cannot_resolve_its_own_uncertain_attempt` (binary): record 63,
  record 64 through the operator listener, then row 9's three calls and the paused refusal.
- Test 2, `a_stale_index_is_refused_and_read_again` (in process): record 11, seats A and B queued
  on `USDT/ethereum-sepolia`, both read index 1; A and B posted at index 1 together (one taken,
  the other refused by the index check); B reads 2 and binds record 14; the BTC seat (record 12)
  leaves the index unchanged; B at index 2 with one signature (400), with a stranger's second
  signature, with signatures over A's account and with a used nonce (each 409). Bodies are signed
  by the vectors' operator keys with `fbx-operator`'s seat-address signer (`lib.rs:951`).
- Test 3, `watch_lists_house_operations_and_failed_executions` (in process): the whole
  `rehearsal_sepolia` and `mainnet_usdt`, then a restore from the writer's snapshot: the same
  answers; a test journal's answers keep their shape.
- Test 3b, `custody_gas_is_bounded_by_each_attempts_prepared_terms` (in process): for
  `completed`, `paid_twice`, `execution_failed` and each eligible `failed` spender, a control at
  the gas limit and the max fee (ETH house down by exactly `used x price`), then `used` one above
  the limit, the price one above the max fee, a fee 1 wei off the product and gas on an already
  booked spender, each refused by name with no balance record. A spender `txid` under two
  attempts with the same block and gas is a second control, charged once (section 4, changed
  kinds; `ledgers.rs` sums distinct spenders); the same spender with another block or gas, and a
  `network_fee` that counts it twice, are each refused.
- Test 4, `a_repeated_house_request_answers_its_record_through_races_restarts_and_reorgs` (in
  process): two same-body sweeps sent together (both 200, one `first`, one position), two with
  different amounts together (one 200, one 409), a top-up reusing the sweep's `client_id` (409);
  then a lost answer retried after a writer restart, after a restore from a snapshot taken after
  the sweep, and after the sweep's completion is reopened by a reorg: each answers the original
  position, and the journal holds exactly one request record per `client_id`.
- Guards: `the_list_is_the_routers`, `every_internal_call_is_registered_only_on_its_listener`
  (CALLS gains three rows, `Journal::PilotRules`), `every_fenced_call_rejects_a_missing_stale_or_expired_lease`
  (`SECTION_4_FENCED` + 3); `tests/internal_protocol.rs` gains each grammar.

**Other files.** Section 6 gains rows 1, 3 and 5's rules and the table above; spec 1o section
3's table and section 4's fenced list; a README Verify row; `crates/fbx-api/Cargo.toml`,
`Cargo.lock`. Generated or checked files: none (`openapi.json` names no `/internal/` path,
`grep -c internal/v1` gives 0; no vector change, so the fuzz counts stay; no migration).

**Launch scope.** S6 lifts neither `PILOT_LAUNCH_LATER` (`writer.rs:312`) nor the setting's
refusal. Gate G5 (section 2) owns both and their tests, the launch `clock_high` fix, and this
statement: once a pilot-rules journal can launch, plan 1zs slice 15 part 3's merge B is its
rollback floor (plan 1zs, 3.5). S6 needs no launch: the writer replays and snapshots rehearsal
journals (#447, #457). The binary start on a rehearsal prefix is unproven and is the tests
commit's first step; if it fails, test 1 moves to `mainnet_usdt`'s same records.

Total 22 agent-days, against the plan's 15 for "the USDT format gate and writer side" (plan,
Variant M, "What to build"). The difference is the rehearsal journal (section 3, about 3 days in
S0 to S2), sender recovery (1 day) and the API (S6), which the plan did not price. The manual adapter itself is not here.

## 10. Out of scope

- The automated Ethereum custody service: spec 3b slices 7d to 7j. These records serve it later;
  3b's slice table must then take a rehearsal journal for its Sepolia certification.
- Tron: no rail, no records (`USDT/tron-*` keep 1c's test rules).
- The manual adapter, its commands and checks, the funding monitor, and spec 1m's manual-signing
  amendment of the lease timing (plan, Variant M).
- The operator routes and command line for `attempt_resolved` and the rest (G4), and the mainnet
  launch path (G5), which waits on this plan (section 2).
- Origin of ETH house funding: `house_funded` carries no `origin` today; spec 3b's "only from an
  owner inventory address" stays the custody side's rule.
- On-chain returns of suspense or of a stranger's ETH (spec 3e).

## 11. Open questions for the owner

1. **The rehearsal journal** (section 3): a launch key `pilot_rules` that runs every pilot rule on
   testnet4 and Sepolia. Recommended: yes; without it nothing tests the pilot's records on a real
   test chain before real money.
2. **Index proof.** Should the launch carry the Ethereum account's extended public key, so replay
   proves each index derives its address? Recommended: no for Variant M: both operators sign each
   seat address after reading it on the device's screen, and an extended public key in the journal
   ties every seat address together publicly.
3. **Top-up cap.** 10^16 wei (0.01 ETH, about US$16 by the plan's prices, section 2a) per sweep, as
   a format constant. Recommended: yes.
4. **Signed seat addresses.** Both operators sign every pilot-rules `deposit_address`, Bitcoin
   included (section 4). Recommended: yes; it costs four signing sessions and closes the one path
   where a journaled top-up pays an address we do not hold.
5. **A Bitcoin resolution's form.** Plan 1zo resolves an `ambiguous` withdrawal on any rail, but
   a pilot-rules `attempt_resolved` must carry Ethereum gas. Should a resolution on a Bitcoin
   rail carry `gas` null and `network_fee` its prepared fee, as a Bitcoin completion does?
   Recommended: yes; the checker and the writer then take the plan 1zr form on every rail.

## 12. Not verified

- How spec 3a-3's G7b tests "run on regtest under pilot rules" (plan, G7b): not found in the
  exchange repo; this plan's rehearsal journal may overlap it.
- The Sepolia chain id 11,155,111 and anvil's 31,337 are from EIP-155 registries and spec 3b, not
  measured here.
- That Ledger and Trezor sign an ERC-20 `transfer` from a non-zero index with a custom nonce:
  the plan states it (line 327); no device was tested.

## Review

Codex (`gpt-6.1-terra`, high effort, read-only), two rounds, 2026-12-04. Round 1, nine findings:
seat addresses now signed by both operators; the launch order covers S0 to S6 with a release
preflight; failure proofs name attempts a failed execution killed; a shared spender's gas counts
once; the top-up cap counts paid resolutions and paid-twice records; the writer and replay recover
the signer (check 5a); consumed nonces include paid-twice records; refusal tests run a valid control
and assert the reason; snapshot executions keep `state_before`. Rebutted in part: a reconciliation
entry's gas stays the service's reading, as for every entry (1c:165). Round 2, three findings, all
taken: proofs also name attempts a `not_paid` resolution killed; the booked-gas rule is judged at
the cut W; the preflight runs each plant's control and requires its reason.
