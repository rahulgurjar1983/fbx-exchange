# Snapshot encoding 4

Encoding 4 is the snapshot object of record format 2 (spec 1c, section 6, kept in the private operations repository).
It is encoding 3 (`snapshot_encoding_3.md`) with the changes below; where this file is silent,
encoding 3's text stands. This file names every field it adds or changes, its CBOR type and its
place. `snapshot_encoding_4_state.json` holds one fixed writer state in the JSON form below.
`snapshot_encoding_4.py` encodes that state from these files alone, and writes its bytes and their
SHA-256 to `snapshot_encoding_4.hex`. It and `snapshot_encoding_5.py` share one encoder,
`snapshot_encoding.py`, whose `VERSIONS` table holds the only differences: the format number, the
default files, and whether `book.batches` keeps only the batches a live, rotation or sealed order names. The Rust encoder must make exactly those bytes from the same
state, and the Rust decoder must read them back to it.

The mainnet fixture `snapshot_encoding_4_mainnet_state.json` is the mainnet journal at record 48,
after a paid resolution and a `rail_stopped` disposition. Its bytes are in
`snapshot_encoding_4_mainnet.hex`. `snapshot_encoding_4_mainnet_early_state.json` is the same
journal at record 29 and is used to test unprepared authorizations.
`snapshot_encoding_4_mainnet_edge_state.json` and its hex are a synthetic continuation of the
record-48 state: they include an ended resolution, a later live resolution, and a Bitcoin null
origin. Its hash is a fixed synthetic value, not a claim that the continuation is in the journal.

## Rules

Encoding 3's rules stand: CBOR (RFC 8949), definite lengths only, no tags or floats; maps in the
order this file lists, every key present and no other; uints in shortest form; pairs sorted by key
rising, keys unique, keys comparing as unsigned integers, byte strings bytewise and texts by code
point.

## Value types

Encoding 3's types stand, changed and added as below.

| Type | CBOR | JSON form in the state file |
| --- | --- | --- |
| `sats` | `amount`: satoshis. Under format 2 a whole-lot multiple of 10,000 only where this file says `lot_sats` | integer |
| `lot_sats` | `amount`, a multiple of 10,000: a BTC reserve or an order's BTC hold, which still move whole lots | integer |
| `micros` | `amount`: micro-USDT | integer |
| `amount` | 0 to 2^126 in the asset's smallest unit (satoshis, wei, sun, micro-USDT): a uint up to 2^64 − 1, and above it a tag-2 bignum (RFC 8949 section 3.4.3) whose byte string has no leading zero byte, so each value has one encoding | integer |
| `signed` | array `[negative, magnitude]`: bool, then `amount`; zero is `[false, 0]` and `[true, 0]` is refused | `[bool, integer]` |
| `asset` | text, one of `BTC`, `ETH`, `TRX`, `USDT` | text |
| `user_asset` | text, `BTC` or `USDT` | text |
| `rail` | text, one of format 2's ten rail ids (section 2) | text |
| `address` | text matching `^[A-Za-z0-9]{20,128}$` | text |
| `identity` | text: the identity's canonical JSON (keys sorted, no spaces), as in a record, with the fields of section 4's identity grammar | text |
| `block` | map `hash` (`hash`), `height` (uint, 0 to 2^53 − 1) | `{"hash": ..., "height": ...}` |
| `cursor` | the same map as `block` | the same |
| `txid` | bytes 32 | 64 lower-case hex |
| `tx` | bytes, 1 to 2^19 bytes: a signed transaction | lower-case hex of even length |
| `operator_key` | bytes 32: an Ed25519 public key (RFC 8032) | 64 lower-case hex |
| `nonce` | bytes 16 | 32 lower-case hex |
| `ledger` | `account` whose 16 bytes are `ff`, a role (`01` house, `02` suspense), then the asset id's ASCII bytes left-padded with zero bytes (section 3) | 32 lower-case hex |
| `occurrence`, `attempt` | uint, 1 to 2^53 − 1 | integer |
| `withdrawal_id` | `seq`: the sequence number of the `withdrawal_requested` record | integer |

## Enums

Encoding 3's enums stand, and:

| Enum | Values |
| --- | --- |
| `reject` | encoding 3's sixteen, `frozen` (record format 2, section 2), and `price_range` and `value_too_large` (section 9; amended 2026-11-13: an account's answers keep a version-2 rejection, so encoding 4 must hold it) |
| `disposition` | `credited`, `suspense`, `house`, `foreign`, `quarantined` |
| `state` | `requested`, `cancelled`, `sending`, `in_flight`, `completed`, `failed`, `ambiguous` (mainnet only, plan 1zo) |
| `attempt_kind` | `send`, `bump`, `cancel` |
| `result` | `broadcast`, `refused`, `unknown` |
| `feed` | `deposits` |

## Changes inside `book`

- **`funds`**: `btc_available` is `sats` (any number of satoshis, since deposits and withdrawals
  move them); `btc_reserved` is `lot_sats`. The engine never holds a ledger account or a negative
  amount: debt lives in `custody.debt`.
- **`held`** (an open order's hold): BTC amounts are `lot_sats`.

## The object

The top level is a map, in this order:

| Key | Type |
| --- | --- |
| `format` | uint, exactly 4 |
| `position` | `position` |
| `hash` | `hash` |
| `rule_version` | uint, 1 or 2: the open batch's rule version (record format 2, section 9). 2, or 1 between a `format_upgrade` and its first `seal` |
| `record_format` | uint, exactly 2 |
| `assets` | array of maps `asset` (text), `scale` (uint): exactly `[{"asset":"BTC","scale":8},{"asset":"ETH","scale":18},{"asset":"TRX","scale":6},{"asset":"USDT","scale":6}]` |
| `rails` | array of maps `rail` (`rail`), `minimum` (`amount`), `token` (`address` or null), by rail rising, rails unique: the generation's first record's `rails`, with section 2's minimums and tokens |
| `operators` | array of exactly two `operator_key`, rising, the two differing |
| `limits` | array of exactly four arrays [`asset`, ceiling (`amount`), day (`amount` or null), exchange_day (`amount` or null), net (`amount` or null)], by asset rising, one per asset: the limits in force at `position` (section 2) |
| `markets` | null, or an array of exactly one array [`BTC-USDT` (text), max_lots (uint, 1 to 10,000,000), max_open (uint, 1 to 200), max_price (uint, 1 to 10,000,000,000), max_value (`amount`, 1 to 10^14), min_price (uint, 1 to max_price)]: the market limits in force (section 9). Null exactly when `rule_version` is 1 |
| `markets_next` | null, or an array as `markets`, never equal to it: the market limits waiting for the next batch to open (section 9). Never null when `rule_version` is 1 |
| `terms` | encoding 3's map, except `rule_version`: 1 or 2, its listing's (1 for a journal that upgraded, 2 for a format-2 launch; section 9) |
| `book` | encoding 3's map, with the changes above |
| `custody` | map, below |
| `keys` | map, below (spec 1k section 1) |
| `confirmed` | map `last` (`position` or null), `unconfirmed` (`position` or null): section 6's |
| `pilot` | pilot-rules only: the map below, appended after `confirmed`. A test journal omits this key entirely, preserving the existing fifteen-key snapshot and its bytes. A mainnet snapshot must include it; a rehearsal journal's snapshot, on one of the two rehearsal rail sets, includes it; no other rails carry it (plan 1zs slice 15 part 2b, S1). |

## `pilot`

The map has these keys in order. A `position` is the generation and sequence of the named record;
times are microseconds since the epoch, as in encoding 3.

| Key | Type |
| --- | --- |
| `owner_wallets` | pairs [`rail`, `address`, wallet], sorted by rail then address. Each wallet map has `state` (text: `pending`, `active`, `suspended`, `removed`), `active_at` (`time`), `added_time` (`time` of its current add), `time_high` (`time`: plan 1zs's group, below), `recovery` (generation bytes or null), and `events` (array of signed-record maps). Each event map has `kind` (text `added`, `removed`, or `confirmed`), `position` and `recovery` (generation bytes for a confirmation, null otherwise); events are ordered by sequence and retain all signed add, removal and confirmation positions. Recovery is set on the wallet exactly when suspended. |
| `enrolled` | pairs [`seat`, `account`] by seat, seats and accounts unique. Seats are `auditor`, `maker`, `retail-1`, `retail-2`. |
| `rail_flags` | pairs [`rail`, map], one per rail sorted by rail. The map has `paused`, `closing`, `funding_stop`, all bool, in that order. |
| `house_records` | arrays [`rail`, `address`, `asset`, `position`], by the first three fields, exactly the entries in `custody.house_addresses` and the position of each signed `house_address`. |
| `authorizations` | arrays [`withdrawal_id`, `attempt`, map], by id then attempt, with every authorized attempt, including live unprepared attempts and dead attempts. The map has `kind`, `destination` (`address`), `amount`, `inputs_or_nonce`, `fence`, `position`, `live`, in that order. `inputs_or_nonce` is a nonempty array of maps `txid` (32 bytes), `vout` (uint up to 2^32 − 1), sorted by txid then vout and unique, for Bitcoin; for Ethereum it is a uint from 0 to 2^53 − 1. `fence` is a uint from 1 to 2^53 − 1. `live` is bool, false for an ended withdrawal. |
| `highest_fence` | null before any authorization or preparation, otherwise the highest fence journaled by either kind, a uint from 1 to 2^53 − 1. It can exceed every authorization's fence. |
| `launch_hash` | 32 bytes, the launch record's hash, retained for mainnet signature verification. |
| `house_operations` | Plan 1zr. Pairs [`id` (uint, the request's sequence), map], by id. The map has, in order, `kind` (text `sweep` or `top_up`), `client_id`, `rail` (a `USDT` Ethereum rail for a sweep, an `ETH` one for a top-up), `address` (the sweep's source or the top-up's destination), `amount` (positive), `sweep` (the swept operation's id for a top-up, null for a sweep), `state` (as a withdrawal's), then the attempt fields of a mainnet withdrawal: `attempts`, `broadcasts`, `completions`, `paid_twice`, `failures`, `newest_broadcast`, `resolutions`. |
| `executions` | Plan 1zr. Arrays [`id`, `attempt`, `occurrence`, map], by id, attempt and occurrence, every `attempt_execution_failed` of any operation, live or reopened. The map has `txid`, `block`, `gas`, `network_fee` (equal to its gas used times effective price), `live` (bool), `state_before` (text `sending`, `in_flight` or, in a pilot-rules journal only, `ambiguous`: the state the failed execution found, which a reopening returns to; plan 1zzc widened it in place under 001a's exception, the same in encoding 5) and `untouched` (bool: live and no later record named the operation, as a resolution's). |
| `indices` | Plan 1zr. Pairs [`network` (an Ethereum-family network of `check/networks.py`), next index (uint 1 to 2^31)], by network: the index the network's next `deposit_address` takes. Exactly one entry per Ethereum-family network of the snapshot's rails, each one plus the `custody.addresses` entries on that network's rails. |
| `sender_nonces` | Plan 1zr. Arrays [`network`, `address`, nonce (uint up to 2^53 − 1)], by network then address: each sender's highest nonce consumed by a live final record of ours (a failure spender whose txid two attempts of the operation share is the lower-numbered attempt). One entry per sender that has consumed a nonce, none for any other. |
| `deposit_day` | Plan 1zs. Pairs [`asset` (`BTC` or `USDT`), `amount`], by asset: each asset's `deposit_day` in force (plan 1zs section 3.2). |
| `deposit_daily` | Plan 1zs. Arrays [`account`, `asset` (`BTC` or `USDT`), map `day` (uint), `amount`], by account then asset: the account's credits of the asset on the UTC day of its newest credit (plan 1zs section 3.2). No entry before its first credit. |
| `kill_switches` | Plan 1zt. Map `market_halt`, `deposits_stop`, `withdrawals_stop`, in that order, each null when off, or a map of the switch's active stop (its `on:true` record): `position`, then its scope, `book` (text, exactly `BTC-USDT`) for `market_halt` and `rail` (exactly null, every rail) for the other two. Each `seq` is at most the snapshot's, and no two are equal. |
| `switch_nonces` | Plan 1zt. Map `stop`, `resume`, each an array of `nonce`, rising, unique: every `on:true` and every `on:false` nonce of the three kinds. `stop` has exactly as many entries as `resume` plus the non-null `kill_switches`. |
| `held` | Plan 1zt. Arrays [`position` (the arrival's disposition record), `identity`, `occurrence`, `seat` (`account`)], by position rising, identities unique: the live arrivals a deposits stop holds. Each position's `seq` is at most the snapshot's; each identity and occurrence is a `custody.dispositions` entry that is live, `suspense`, not credited out, with reason `rail_stopped`, and `custody.addresses` binds its identity's `to` on its rail to `seat`. Empty until plan 1zt slice 2, which a restore names when it refuses a non-empty one. |
| `certification_profile` | Plan 1zt. Bool: true exactly when the journal's `launch` carries `certification_profile` (spec 1m section 1). |

**Plan 1zt's form.** The four keys from `kill_switches` to `certification_profile` are required
in every `pilot` map, after plan 1zs's group (plan 1zt section 5.1, decision 9); a map without
them is refused ("pilot: keys"). Encoding 5's `pilot` map takes them in the same place.

**Plan 1zs's form.** Plan 1zs's group is required in every `pilot` map (plan 1zs section 4,
"Slice 15, part 1"): the keys `clock_high`, `deposit_day` and `deposit_daily`; on each `authorizations` entry
`time` (the `attempt_authorized` record's time) and then `time_high` (its high-water time, plan 1zs
section 2.4: the latest record `time` from the authorization up to `position`, or up to the
attempt's `withdrawal_prepared` if it came first), between `position` and `live`, so a restore
computes each attempt's age as replay does; and on each `owner_wallets` entry `time_high`, between
`added_time` and `recovery`: the latest record `time` from its newest add or confirmation up to
`position`, taken while the wallet is pending or active. The map's `clock_high` (`time`, just before
`deposit_day`, never null: every snapshot covers a record) is the latest record `time` of the
journal up to `position`; every authorization's and wallet's `time_high` is at most it. An authorization's `time_high` is at
least its `time`. A pending wallet's `time_high` is below its `active_at`, an active one's at least
its `active_at`, and every wallet's at least its `added_time`. `deposit_day` holds exactly `BTC`
and `USDT`, since every pilot-rules journal's limits carry `deposit_day` (plan 1zs, slice 15 part
2a); an empty one is refused. The snapshot's `BTC` and `USDT` `day`, `exchange_day` and `net`, and
each `deposit_day`, are at most plan 1zs section 3.3's maxima. A map without the group (spec 1m's form) is refused; no stored
object has one, since no pilot-rules journal has launched. Plan 1zr's four keys are required
beside plan 1zs's group (plan 1zs slice 15 part 3, merge B): a map without either group is refused
("pilot: keys"). The top-level `limits` stays four members wide, so a test journal's snapshot does
not change.

**Plan 1zr's form.** The last four keys are required in every `pilot` map. With them, `gas` is appended
to every `completions` and `paid_twice` entry (a map `effective_price`, `used`, both `amount`,
`used` at least 21,000 and `effective_price` at least 1, or null on a Bitcoin rail) and to every
`resolutions` entry (a gas map on an Ethereum rail, null on a Bitcoin rail, where a resolution of an ambiguous withdrawal keeps record format 2's form), in `custody.withdrawals` and in `house_operations` alike; and on an
Ethereum rail (every house operation, and a withdrawal whose rail's network is `ethereum` or
`ethereum-*`) each failure proof spender is the map `block`, `gas` (a gas map, or null for a
spender that is not one of our unbooked attempts), `txid`, in that order. A Bitcoin withdrawal's
spender keeps `block`, `txid`. The Rust writer encodes this form from plan 1zs slice 15 part 3's
merge B, and it is the only mainnet and rehearsal form: a map without the four keys, the form
before it, is refused; no stored object has one, since no pilot-rules journal has launched. A rehearsal journal's snapshot carries
the `pilot` map as a mainnet one does. Fixture: `snapshot_encoding_4_pilot_eth_state.json`, encoded
to `snapshot_encoding_4_pilot_eth.hex`; `snapshot_encoding_4_selftest.py` checks both bytes and the
plants that break each rule above. Fixture `snapshot_encoding_4_ambiguous_state.json`, encoded to `snapshot_encoding_4_ambiguous.hex`, is the Rust writer's snapshot of an ambiguous Ethereum withdrawal whose failed execution found it `ambiguous` (plan 1zzc T15); `snapshot_encoding_5_ambiguous_state.json` and `.hex` are the same state in encoding 5.

**Plan 1zr's rules (plan 1zs slice 15 part 3, 3.2).** A reader checks these on the object alone:
- A house operation's id is at most the snapshot's position (a request moves no money, so its record can end a transaction) and is no withdrawal's; its `client_id` is
  unique among house operations; a top-up's `sweep` names a sweep with a lower id on the same
  network; its `address` is canonical for its rail, no token of the snapshot's rails, and a seat
  address (`custody.addresses`) of its network. Its attempts, broadcasts, settlements, failures and
  resolutions pass every check a mainnet withdrawal's pass, and it holds nothing.
- Its authorizations: a sweep's send or bump pays its network's house the sweep's amount, a
  top-up's pays its destination, and a cancel of either pays zero to the operation's sender (a
  sweep's source seat, else the network's house). Live authorizations reserve a nonce per
  network and sender, so a seat's sweep and a house withdrawal may each hold the same nonce.
- Each execution names an operation the snapshot holds on an Ethereum rail and a prepared send or
  bump of it with its txid; its fee is at most the attempt's prepared `network_fee`; an ended one
  is not `untouched`; a live one is the only live outcome of its attempt, and its nonce is dead
  for the attempt's authorizations. Executions share an attempt's occurrences.
- Every gas map's product is its record's `network_fee`, at most the attempt's prepared
  `network_fee`; a failure's `network_fee` is the sum of its distinct spenders' gas, each non-null
  spender one of our prepared attempts within its bound. A resolution on an Ethereum-family rail
  is booked from its gas; spec 1m's "`USDT/ethereum` only" and "fee of the prepared attempt" hold
  only for the form without plan 1zr's keys.
- `indices` and `sender_nonces` are recomputed from the object and must be equal.
- Conservation: O counts each live completion's, paid-twice record's, failure's and not-paid
  resolution's fee of a house operation, and each live execution's fee, in the rail's fee coin; it
  never counts a house operation's `amount`.

Pilot-rules inventory, seat, house and destination addresses use the canonical address rules of
spec 1c section 2 for their rail's network (plan 1zs slice 15 part 2b, rules 2, 3 and 5): a
lower-case P2WPKH or P2TR address with the part `bc` on `bitcoin`, `tb` on `bitcoin-testnet4` and
`bcrt` on `bitcoin-regtest`, or 0x and 40 lower-case hex digits other than the zero address,
Tether's contract and every `rails` token. The Ethereum house entries of one network share one
address. Inventory is on user rails, its activation is at least
24 hours after the current add, and non-removed inventory cannot overlap deposit or house addresses
on the network. Signed positions are no later than the snapshot. Restoring verifies the positions
and signed history against the journal.

For a mainnet withdrawal `attempts` is pairs [`attempt`, prepared-attempt map], sorted by attempt;
the map is unchanged. Attempt numbers can have gaps, because authorization numbers attempts and a
preparation names an authorized attempt not yet prepared. A test withdrawal retains the original
array of prepared-attempt maps. A mainnet `requested` withdrawal can have unprepared authorizations;
it has no prepared attempts. A cancelled withdrawal has no authorizations. This follows spec 1c
section 2: "prepared attempts may have gaps (an authorized attempt never prepared" and section 4:
"Once a withdrawal has any `attempt_authorized` (prepared or not, of any kind), its
`withdrawal_cancelled` is refused". Failure proofs name live authorized sends and bumps, including
unprepared attempts, per spec 1c section 4's mainnet failure rule. The failure record's own position
is not carried; determining exactly which authorizations were live at that earlier position requires
the authoritative journal. The encoder checks that proof entries name authorized sends or bumps and
that the network fee cannot exceed the fees of the prepared spenders.

## `keys`

A map in order `entries`, `creation_operations` (spec 1k section 1). `entries` is pairs
[`key_id`, map], sorted by unique 16-byte key id. The map has, in order, `account`
(16 bytes), `permissions` (array of text, sorted and unique, containing `read` and
optionally `trade` and `withdraw`), `ip_ranges` (array of unique canonical CIDR text,
sorted lexically, host bits zero), and `state` (text `created` or `revoked`). Withdraw
requires at least one range. The ranges are retained to validate later scope changes.
`creation_operations` is an array of `[account, operation_id]`, each 16 bytes, sorted
by account then operation id bytewise, unique. It includes operations for revoked keys.
The journal, including its pre-snapshot history, is authoritative; restore checks both
collections against it at the snapshot position. Delivery states creating, active and
suspended live in the key store, not this map.

## `custody`

A map, in this order:

| Key | Type |
| --- | --- |
| `ledgers` | pairs of `ledger` → `signed`: each house and suspense account's `available`, for every ledger whose `available` is not 0. A suspense entry is never negative |
| `held` | pairs of `account`, `user_asset` → `amount`, each above 0: the withdrawal holds |
| `debt` | pairs of `account`, `user_asset` → `amount`, each above 0 |
| `fees` | pairs of `asset` → `amount`, above 0: withdrawal fees taken. Every format-2 withdrawal fee is 0, so under format 2 this is empty, and the encoder refuses an entry |
| `daily` | pairs of `account`, `user_asset` → map `day` (`day`), `amount` (`amount`): the account's withdrawals of the asset on the UTC day of its last request |
| `exchange_daily` | pairs of `user_asset` → map `day` (`day`), `amount` (`amount`): every account's withdrawals of the asset on the UTC day of the asset's last request |
| `addresses` | pairs of `account`, `rail` → `address`: each deposit address |
| `house_addresses` | array of `[rail, address, asset]`, rising by all three, unique |
| `dispositions` | pairs of `identity` → map, in this order: `occurrence` (`occurrence`), `kind` (`disposition`), `account` (`account` or null: the user for `credited`, the suspense ledger for `suspense`, the house ledger for `house`, null for `foreign` and `quarantined`), `asset` (`asset`, or null for `foreign`), `block` (`block`), `live` (bool), `credited_to` (`account` or null: set only for a `suspense` entry an operator credited out). The latest occurrence per identity. In a mainnet journal append `rail` (`rail`), `reason` (text or null), `origin` (array or null), and `inventory_origin` (bool or null), as below. |
| `withdrawals` | pairs of `withdrawal_id` → map, below |
| `client_ids` | pairs of `account`, `client_id` → `withdrawal_id` |
| `cursors` | pairs of `rail`, `feed` → `cursor` |
| `nonces` | array of `nonce`, rising, unique: every `house_adjusted.nonce` and `limits_changed.nonce` |
| `reconciled` | pairs of `asset` → map `cut` (`position`), `difference` (`signed`), `adjusted_since` (bool): the asset's latest `reconciliation` |
| `paused` | array of `asset`, rising, unique |
| `baseline` | pairs of `asset` → `amount`, above 0: B of section 4's equation |
| `adjusted` | pairs of `asset` → `signed`, not 0: J of section 4's equation |
| `flow` | pairs of `asset` → `amount`, above 0: the asset's gross flow G (section 3, "Gross flow") |
| `net` | pairs of `user_asset` → `signed`, not 0: the asset's net deposits N (section 3, "Net deposits") |

**No zero entries.** An amount that is 0 has no entry in `ledgers`, `held`, `debt`, `fees`, `baseline`,
`adjusted`, `flow` or `net`, so one state has one encoding; an absent entry counts 0.

A **withdrawal** is a map, in this order:

| Key | Type |
| --- | --- |
| `account` | `account` |
| `rail` | `rail` |
| `to` | `address` |
| `amount` | `amount` |
| `fee` | `amount`, exactly 0 under format 2 |
| `client_id` | `client_id` |
| `state` | `state` |
| `attempts` | array of maps, the n-th the attempt numbered n: `kind` (`attempt_kind`), `tx` (`tx`), `txid` (`txid`), `network_fee` (`amount`), `change` (uint, 0 to 2^53 − 1, or null), `expiry` (`time` or null), `sent` (bool) |
| `broadcasts` | array of maps `attempt` (`attempt`), `result` (`result`), `reason` (text of 1 to 1,024 code points with no control character, U+0000 to U+001F or U+007F to U+009F, or null; text only with `refused`), in journal order |
| `completions` | array of maps `attempt`, `occurrence`, `txid`, `block`, `network_fee` (`amount`), `live` (bool), by attempt then occurrence rising, unique |
| `paid_twice` | array of maps with the same keys as `completions`, by attempt then occurrence rising, unique |
| `failures` | array of maps `occurrence`, `live` (bool), `proof`, `network_fee` (`amount`), by occurrence rising, unique |

In mainnet withdrawals append `newest_broadcast`, pairs [`attempt`, `result`] sorted by attempt,
exactly the newest result of each attempt with a broadcast. `broadcasts` retains all results in
journal order: whether an attempt has *ever* broadcast is also needed when a rail is paused. Append
`resolutions`, maps sorted by attempt then occurrence, with `attempt`, `occurrence`, `outcome`
(text `paid` or `not_paid`), `block`, `network_fee`, `before` (text `sending`, `in_flight` or, mainnet only, `ambiguous`),
`started_at` (`position`), `ended_at` (`position` or null), and `untouched` (bool, whether no later
record naming this withdrawal has been journaled). A null end means the resolution is live. An
ended resolution has `untouched` false. A paid resolution has a matching completion with the same
attempt, occurrence, block, fee and liveness; it is counted only once in conservation. A live
`not_paid` resolution contributes its network fee to outflow. Occurrences are shared across
completions, paid-twice records and resolutions, and are contiguous per attempt.

For a mainnet disposition `rail` is the disposition's rail, even for `wrong_asset`; `reason` is
the journal's reason for suspense or quarantine and null for a credit, house or foreign entry.
`origin` is the journal's origin array for a credit or suspense entry, null for other kinds. It is
nonempty, addresses sorted and distinct, with at most one null first (a Bitcoin input with no
address); Ethereum has exactly one non-null address. `inventory_origin` is the verdict at the
disposition's position, not a recomputation from today's inventory; it is null exactly when `origin`
is null. An origin array containing null has a false verdict. `unknown_origin` requires false;
`over_limit` and `rail_stopped` require true. Only those latter two suspense reasons may have
`credited_to` set in a mainnet journal.

The journal's generic record-key sets and historical balance sums are reconstructed from its
pre-snapshot records, which remain authoritative. The prepared transaction-id set is derived from
all retained prepared attempts; account-to-seat, address ownership, effective rail state and latest
broadcast are derived from the stored arrays. Pending balance blocks and reopening transactions are
empty at a valid snapshot boundary. A resolution's `untouched` replaces replay's numerical touch
counter for its one future use. The journal must also supply its generation ancestry and the
record-key history to verify positions and old reconciliation cuts; these cannot be inferred from
the snapshot object alone.

A **proof** is a non-empty array of maps `attempt` (`attempt`), `spenders` (a non-empty array of maps `block`
(`block`), `txid` (`txid`), by txid rising, unique), by attempt rising, unique: section 4's proof.

## Consistency

The object is one the writer could have made, so encoding 3's consistency rules hold for `book`,
and these, and the encoder refuses a state that breaks one:

- Every `ledger` key of `ledgers` is a house or suspense id of one of the four assets; no
  ledger id is a key of `book.engine.accounts`, `held`, `debt`, `daily`, `addresses` or
  `client_ids`.
- An account with a `debt` entry for an asset has 0 available in that asset in
  `book.engine.accounts` (section 3).
- `paused` is exactly the assets whose `reconciled` `difference` is negative.
- `rails` is valid under section 2: each minimum is its asset's, a `USDT` rail names a token and
  no other rail does, and no two rails on one network share a token. Every rail the custody state
  names is one of `rails`.
- `limits` is valid under section 2: each ceiling is at least 1, at least the `minimum` of every one of `rails` of its asset, and at most its asset's hard maximum (21,000,000 BTC = 2.1 × 10^15, 10^27 wei, 10^18 sun, 10^18 micro-USDT); `BTC` and `USDT` have a day at most their ceiling, `ETH` and `TRX` a null day; `BTC` and `USDT` have an exchange_day and a net each null or at most the asset's hard maximum, `ETH` and `TRX` both null.
- `exchange_daily` holds an entry for exactly the user assets with a `daily` entry, each with the latest day of the asset's `daily` entries and the sum of the `daily` amounts with that day: each account keeps its latest day, and no request is on a day before the asset's newest.
- `client_ids` holds exactly each withdrawal's (`account`, `client_id`) → its id.
- `held` holds, per (account, user asset), the sum of `amount` + `fee` of the withdrawals in
  `requested`, `sending` or `in_flight`, and no zero entry.
- Every position the custody state names is at or before the snapshot's `position`: each
  withdrawal id is below its `seq`, and each reconciled `cut` and `confirmed` position at or below it.
- A withdrawal is one section 4's state machine makes: a `requested` or `cancelled` withdrawal has
  no prepared attempts; in a test journal prepared attempt 1 is a `send`, while in a mainnet journal
  authorized attempt 1 is a `send`, preparation names an authorization and prepared numbers may
  have gaps; in `sending` the newest prepared attempt is not sent (only
  `withdrawal_prepared` enters `sending`, and `withdrawal_sent` leaves it; `in_flight` may hold an
  unsent attempt, after a reopening); a broadcast, completion or paid-twice record names an attempt it has; a completion or
  paid-twice record names a `send` or `bump` attempt, with that attempt's `txid` and `network_fee`;
  each attempt's completion and paid-twice occurrences together are 1 to n, and the failures'
  occurrences 1 to n; exactly one completion is live in `completed` and none otherwise; exactly
  one failure is live in `failed` or `ambiguous` and none otherwise; a live paid-twice record exists only in `completed`
  (a reopening resolves one in its own transaction), names no live completion's attempt, and no
  attempt has two; in a test journal the live failure's proof names exactly the `send` and `bump` attempts, rising,
  and a reversed failure's names those of its time (the first k of them, since a reversal returns
  to `in_flight`, where more may be prepared), and no failure's proof names fewer attempts than an
  earlier failure's; in a mainnet journal proof entries name authorized sends or bumps, with the
  additional history-dependent checks described under `pilot`; each test-journal failure's
  `network_fee` is the sum of the prepared `network_fee` of the attempts whose `txid` is among its spenders.
- A disposition's `account` and `asset` are what its `kind` says above; `credited_to` is set only
  for a `suspense` entry.
- **Conservation**, per asset A, on this state (section 4): U + S + H + F = B + I − O + J, where U
  is the sum over the engine's accounts of A's available and reserved (USDT's reserved includes the
  fee reserves), plus `held`, minus `debt`; S and H are the suspense and house entries of
  `ledgers`; F is `custody.fees`, plus `book.engine.fee_account` for USDT; B is `baseline`; I is
  the sum of the identity amounts of the live `credited`, `suspense` and `house` dispositions of
  asset A; O is, over the withdrawals, the `amount` of each live completion and live paid-twice
  record of a withdrawal of A, and, where A is the rail's fee coin, the `network_fee` of each live
  completion, paid-twice record and failure; J is `adjusted`. An asset absent from `fees`,
  `baseline` or `adjusted` counts 0.

## The JSON state file

As encoding 3's: one JSON object with the top-level keys above, each in the JSON form of its type;
key order in the JSON does not matter.
