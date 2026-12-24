# Spec 1o: custody routes and the internal API

Status: draft, after four Codex review rounds. Pilot slice 4. Builds what spec 3 ("The API", "The
custody service"), spec 1c (section 5) and spec 1k (section 2) already decided; it designs only the
parts they left open: the transport, the custody lease, the verified-run holder, the answers and
the errors.

## Why

The writer can already journal every custody record (record format 2, steps 1 to 10). Nothing
outside a test can reach those calls: there is no route for a user to see a deposit address or ask
for a withdrawal, and no way for the custody service (fbx-custody, pilot slice 5) to call the
exchange. This spec is that surface. No new record kind, no change to replay.

## 1. The verified run

Three rules wait on "the backup's verified run" (spec 3, "The backup rule"): an address is shown, an
attempt is broadcast and a cursor is advanced only when the record is inside it.

- The API process holds one **backup position** or none:
  `{bucket, generation, seq, hash, verified_at}` (spec 1n section 3's five values).
- **Source `verifier`** (production). Spec 1n builds the verifier and the route it submits to; this
  spec builds the holder that route calls. The holder takes a checkpoint only when all of these
  hold, and otherwise refuses it and keeps what it held:
  1. `bucket` equals the configured `backup_bucket`;
  2. `generation` is the active chain's;
  3. the journal's record at `seq` on the active chain has exactly `hash`;
  4. it is not behind the held position: on the same generation `seq` is at or above the held
     `seq`, and an equal `seq` carries the same `hash`;
  5. the API has a trusted time (spec 1's clock rule) and `verified_at` is not after it.

  Plan 1zzd section 8.1 makes the position a signed note: the holder first checks its signature
  against the pinned verifier keys, and also refuses a note whose `verified_at` is older than the
  held one, whose custody lines disagree with the journal, or whose last segment the backup lacks (a backup-only check).

  A change of the active chain's generation (a recovery) drops the held position at once. Until
  spec 1n lands, a server configured with `verifier` holds no position and so shows no address.
- **Source `primary`** (certification, CI and local runs, which have one region): the position is
  the archive's acknowledged checkpoint (Records 3), read at each use: its generation, sequence
  number and hash, the primary bucket's name, and `verified_at` the trusted time of the read. The
  setting is `backup_position = "primary"`. It is refused at start for a mainnet journal (spec 1m,
  "Production rules"), which must name `verifier`.
- **Inside** means, at the moment of the check: the API has a trusted time; the position's
  generation is the active chain's; the record's `seq` is at or below the position's; and
  `verified_at` is at most 5 minutes before the trusted time and not after it (spec 1n section 3;
  the bound lives in `fbx-budget`). With no position, no trusted time, a stale or future position,
  or one of another generation, nothing is inside.
- **When it is checked.** Never cached. For an answer that depends on it, the check is the last
  step before the answer is released, after the wait for the archive (section 2): an answer that
  waited while the position went stale, or while a recovery changed the chain, is given as if the
  record were outside.

## 2. User routes

Authentication is spec 1 part 2's: a signed key request or an account session. The account always
comes from authentication, never from the request. Admission of a key is spec 1k's (part B4a): the
key's current state, permission and ranges, checked with the nonce in one transaction. A session is
checked as every existing route checks it: the API accepts only a verified, active AAL2 session
(spec 1i), for reads too. That is stricter than spec 1k's matrix asks of the three `GET` routes and
never looser. `POST` and `DELETE` also need the CSRF token and origin; the `GET` routes do not.

Each answer is held until the archive acknowledges the journal's head as it stood when the service
task finished the call: the last record of the call's transaction (a request writes its
`withdrawal_requested` and then a `balance`), not only its first. This is the watermark every
existing answer waits on (Records 3). During a records outage each route answers 503 `records`.

Amounts in requests and answers are decimal strings in the asset's unit (`"0.00015"` BTC, `"12.5"`
USDT), exact to the base unit, with no exponent, sign or leading `+`; anything else is refused
(spec 3, "Units"). `asset` and `network` together name the rail `<asset>/<network>`.

| Route | Permission | Answer |
| --- | --- | --- |
| `GET /v1/deposit-address?asset=&network=` | read | 200 `{"state":"ready","address":…}` or `{"state":"pending"}` |
| `GET /v1/deposits?before=&limit=` | read | 200 `{"pending":[…],"deposits":[…],"next":cursor or null}` |
| `GET /v1/withdrawals?before=&limit=` | read | 200 `{"withdrawals":[…],"next":cursor or null}` |
| `POST /v1/withdrawals` `{client_id, asset, network, to, amount}` | withdraw | 201 `{"id":…}`; a repeat of `client_id` with the same terms answers 200 with the first id |
| `DELETE /v1/withdrawals/{id}` | withdraw | 200 `{"id":…,"state":"cancelled"}` |

### Deposit address

`ready` only when the account's `deposit_address` record on the rail exists and is inside the
verified run (section 1). Otherwise `pending`; if no record exists the account is queued once
(`Writer::request_address`). A `GET` never writes a record. Refused: 400 `rail` for a rail the
journal does not have or a gas asset's rail.

The record's position comes from the writer, which keeps it with the binding: replay rebuilds it,
and a writer restored from an encoding-4 snapshot reads it from the journal by the record's key
(spec 1c section 5, "Repeats are calls, not records"). A new writer call returns the bound address
with that position.

### Deposits

One entry per transfer (per identity, spec 1c section 4): the state of its **latest occurrence**.
An earlier occurrence that was removed before the transfer was included again is not listed apart;
the journal keeps it. This is what the writer and the snapshot retain, so the list is the same
after a restart, a snapshot restore and a recovery. An encoding-4 snapshot holds neither an entry's
`reason` nor its rail: the restore's read of the journal fills them in, as it does every record
position (spec 1c section 6; `Ledgers::from_encoding_4` and `fill_from`). The writer's view of a
disposition gains the account it was credited out to (`credited_to`), which the snapshot holds.

- **Whose.** A `deposit_credited` entry belongs to the account credited. A `deposit_suspense`
  entry belongs to the account its identity's `to` address is bound to, if any, until it is
  credited out; once `suspense_credited` names an account, the entry belongs to that account only
  and shows as `credited`. A removed entry stays with whoever it belonged to when it was removed.
  House, foreign and quarantined transfers are nobody's and are never listed.
- **Each entry:** `asset`, `network`, `txid`, `k`, `amount`, `state` (`credited`, `suspense`,
  `removed`), `reason` (while `suspense`), `block` (`hash` and `height`).
- **Order and paging.** By block height, highest first, then by the identity's canonical JSON:
  a complete key, so no two entries tie. `limit` is 1 to 100 (default 50). `next` is an opaque
  cursor holding the last entry's whole key; `before` takes it and the page holds the entries
  strictly after that key. A cursor that does not parse is 400 `cursor`. Each page is computed
  from the state at its own call. An entry whose block changes between two pages (removed and
  included again) can show on both or on neither; a client that needs an exact view reads to
  `next` null and reads again.
- **Pending** is apart and not paged: the deposits the custody service last reported (section 3,
  `pending`) whose `to` is an address bound to the account on the report's rail's network, whose
  `token` is that rail's, and whose identity has no **live** journaled disposition. A transfer
  that was removed and is seen again before its new inclusion is final therefore shows twice: its
  `removed` entry in the list and its new inclusion here. Each: `asset`, `network`, `txid`, `k`,
  `amount`, `confirmations`. At most 100, fewest confirmations first, then
  by the identity's canonical JSON; `"pending_more": true` is added when there were more. Given on
  the first page only (no `before`). It is display only and can lag or vanish (section 3).

### Withdrawals

The account's withdrawals, highest id first: `id`, `client_id`, `asset`, `network`, `to`,
`amount`, `fee`, `state` (`requested`, `sending`, `in_flight`, `completed`, `cancelled`, `failed`),
and its attempts, each with `attempt`, `txid` (null until sent), `block` (once completed) and
`confirmations` (from the custody service's last report, else null). `limit` as above; `next` is
the last id of the page and `before` takes it. Ids only grow, so a withdrawal requested between
two pages never moves a later page.

### Request

`client_id` is an integer from 1 to 2^53 − 1.

- **Checks on the request alone run at the route,** against the journal's rails, which never
  change while a writer runs: the rail, the address (below), the amount's grammar and the rail's
  minimum, and the `client_id`'s range. The writer checks the rail, the minimum and the range
  again as replay does; neither answer can differ.
- **Every check that reads changing state runs inside the writer's one request call, with the
  write,** in this order: the repeat, the conflict, the pause, then the writer's `request_check`
  (spec 1c section 4: the freeze, the funds, the gross flow, the day, the daily limits). The
  service task runs one command at a time and a reconciliation is one of its commands, so nothing
  can change between a check and the write. The route decides none of them.
- **Repeat and conflict come first.** Today the writer answers any reuse of a `client_id` with the
  first record. It is changed to compare terms: the same `rail`, `to` and `amount` is a repeat
  (the first id, nothing written); anything else is refused `client_id`, nothing written. A repeat
  is answered whatever the state is now: a request that was taken and is sent again while the
  asset is paused, the account frozen or the day's limit spent answers 200 with the first id. A
  conflict is refused `client_id` in those states too. These are rules of the call, not of replay.
- **Pause.** Spec 3's API refuses a request while the asset is paused; record format 2 itself
  takes the record (spec 1c section 4). So the pause is a rule of the call too: the writer's
  request call applies it after the repeat and the conflict and before `request_check`; replay
  does not apply it.
- **Typed outcomes.** A refusal of the writer's request and cancel calls carries a typed reason
  (an enum), and the service's calls return a typed result (new, repeat, or the refusal's
  reason), so the route never matches on message text. The service task runs one command at a
  time, so it tells new from repeat by whether the journal's head moved in the call.

Outcomes in the order they are decided; the first that applies answers, and a refusal writes
nothing. The first four rows are the route's; the rest are the writer's call:

| Status, code | When |
| --- | --- |
| 400 `rail` | no such rail in the journal, or a gas asset's rail |
| 400 `address` | `to` is not a valid address of the rail's network |
| 400 `amount` | not a decimal of the asset's unit, finer than the base unit, or below the rail's minimum |
| 400 `client_id` | out of range |
| 200, the first id | the account used this `client_id` for the same `rail`, `to` and `amount` (a repeat) |
| 409 `client_id` | the account used this `client_id` for different terms |
| 503 `paused` | withdrawals on the asset are paused (a shortage is unreconciled) |
| 403 `frozen` | the account is frozen (it owes a debt) |
| 409 `insufficient` | above the account's `available`, or the account holds nothing yet |
| 409 `limit` | it would pass the asset's gross-flow bound |
| 503 `clock` | the request's UTC day is before the asset's newest request's |
| 409 `limit` | it would pass the account's daily limit in force, or else the exchange's |
| 201, a new id | otherwise |

### Cancel

Only the owner's withdrawal, only while `requested`. 404 `withdrawal` for an id that is not a
withdrawal of this account (another account's id answers the same 404, so ids leak nothing); 409
`state` once it is `sending` or later; a repeat of a cancel answers 200. Checked and written in one
turn of the service task, as a request is.

### Balance

`GET /v1/balance` gains `btc_held` and `usdt_held` (the amounts held for withdrawals), so a user
sees where a requested withdrawal's money is.

### Address validity

Decided by the network part of the rail id:

- `bitcoin*`: the `bitcoin` crate's `Address` parse, then `require_network` for the rail's network
  (`bitcoin` mainnet, `bitcoin-testnet4` testnet4, `bitcoin-regtest` regtest);
- `ethereum*`: `0x` and 40 hex digits; all lower case is taken, mixed case must pass the EIP-55
  checksum (EIP-55 using RustCrypto `sha3`); all upper case is also accepted; the journaled `to` is the lower
  case form; the zero address is refused;
- `tron*`: base58check with version byte `0x41` and 21 bytes (`bs58` with its `check` feature).

The address must also match record format 2's address grammar. An address that passes here and
that the network still refuses is failed later by the custody service (spec 3, step 3).

### Not here

Rate limits are spec 1k part B6's (`withdrawal`). Enrolment, the owner inventory and rail states
are spec 1m's and attach to these routes there.

## 3. The internal API

Two more listeners, apart from the public one and from each other. The **custody listener**
serves `/internal/v1/…` to the custody service. The **operator listener** serves `/operator/v1/…`
to the operator's command line. No listener routes another's prefix. A role is its listener: no
call is authorised by reading a field of a certificate.

- **Transport.** HTTP/1.1 and JSON over mutual TLS (rustls through `axum-server`, already used by
  the tests). Each listener requires a client certificate that chains to **its own** CA
  (`WebPkiClientVerifier`, no anonymous clients): `custody_ca` for the custody listener,
  `operator_ca` for the operator listener. **The two trust sets must not overlap:** the start
  reads every certificate of both files as a trust anchor (`rustls-webpki`'s
  `anchor_from_trusted_cert`) and refuses, naming both settings, if any anchor of one has the same
  subject public key as an anchor of the other. Two files holding one CA, a bundle that shares one
  CA, and one CA key under two certificates are all refused: comparing file paths or bytes would
  let each of them through. **A client certificate is issued by the listener's CA itself:** the
  verifier (a thin wrapper that hands everything else to `WebPkiClientVerifier`) refuses a
  handshake whose client sends any intermediate certificate. So an intermediate CA that both roots
  have signed admits nobody. What is left is the CA's own act: whoever holds a role's CA key can
  issue that role a certificate for any key, the custody service's included; that is what holding
  the key means, and the operator CA's key stays offline (slice 9). The server presents
  `internal_cert` with `internal_key`. Settings: `custody_listen`, `custody_ca`,
  `operator_listen`, `operator_ca`, `internal_cert`, `internal_key` (files owner-only, checked at
  start). A listener not configured is not served. **There is no plain mode.** Spec 3 allowed
  plain HTTP on loopback; this spec does not, on any address or journal: a plain listener cannot
  tell the custody service from the operator or from any other local process, so it would open
  `suspense_credit` and `house_address` to all of them. A listener configured without its CA, the
  certificate or the key stops the start. Tests and the local stack make their certificates with
  `rcgen`, already a test dependency. The start refuses two listeners on one address.
- **Why the roles are apart.** `house_adjust` and `limits_change` carry two operator signatures
  that replay verifies. `house_address` and `suspense_credit` do not, so only the transport
  stands between the custody service's certificate and those two calls. A custody certificate
  cannot connect to the operator listener.
- **Shape.** Reads are `GET` with query parameters; writes are `POST` with a JSON body: one
  object whose fields are exactly the call's own (the table's) and, on every custody write that
  section 4 fences, `holder` (32 lower-case hex) and `token` (an integer) beside them at the top
  level. `lease` carries `holder` alone. Operator calls carry neither. Any other field, a missing
  field and a value outside its grammar are 400 `malformed`. Where a request
  field is also a record field it has that record field's grammar (spec 1c section 4): amounts are
  base-unit decimal strings, `identity`, `block`, `proof` and `position` are the objects defined
  there. A stopped writer or a records outage is 503. A refusal by the writer is 409
  `{"code":"refused","reason":…}` and writes nothing. A rail outside the journal's `rails` is
  400 `malformed` only in a journal that has rails: a journal whose `rails` is empty (format 1,
  or the local faucet journal of spec 1c section 5, `house_adjusted`) has no rail to hold a
  request to, so there a record write naming a rail keeps the writer's 409, `pending` (which asks the
  writer nothing) stores its report and answers 200, and a read answers 200 with nothing in it.
  A rail outside the grammar is 400 when the body is parsed. Every call that takes a rail then
  checks in one order: the 503 first, then the 400 for a rail the journal lacks, then, on a
  write that section 4 fences, the custody lease.
- **A write's answer** is 200 `{"position":{"generation":…,"seq":…},"first":bool,…}`, held until
  the archive acknowledges the head the call left (as in section 2). `position` is the record the
  call answers; `first` is true when this call wrote it.

Each call, its own request fields (`holder` and `token` are not repeated in each row), and what a
second identical call does:

| Call | Request | A second call | Extra in the answer |
| --- | --- | --- | --- |
| `POST lease` | `{holder}` | section 4 | `token`, `lease_ms` |
| `GET verified_run` | | read | `bucket`, `generation`, `seq`, `hash`, `verified_at`; 503 `backup` when section 1 holds no position inside the freshness bound; 503 `clock` (`not_applied`) while the clock cannot be trusted (#450) |
| `GET address_requests?rail=` | | read | `accounts` |
| `POST address` | `{account, rail, address}` | answers the first record | |
| `POST credit` | `{rail, identity, block}`, and `origin` on a mainnet journal | answers the live record (spec 1c section 5) | `kind` (`credited`, `suspense`, `house_funded`, `foreign`, `quarantined`), `reason` when it has one, `occurrence` |
| `POST removed` | `{identity, occurrence}` | answers the first record | |
| `POST pending` | `{rail, deposits, attempts}` | replaces the rail's report | none: 200 `{}`; no record, no `position` |
| `GET watch?rail=` | | read | spec 1c section 5's `watch`; on a mainnet journal each withdrawal also has `authorizations` and, once one has a resolution, `resolutions` |
| `GET withdrawals?rail=` | | read | spec 1c section 5's `withdrawals` |
| `POST prepared` | `{id, attempt, kind, tx, txid, network_fee, change, expiry}` | answers the first record, whatever the token | |
| `POST broadcast` | `{id, attempt, result, reason}` | on the test rails **writes another record** (one per broadcast, spec 1c section 4), so `first` is always true; in a mainnet journal a call whose `result` equals the attempt's newest journaled `result` answers that record and writes nothing, with `first` false (one record per change of result, spec 1c section 4, "Broadcasts") | |
| `POST sent` | `{id, attempt, txid}` | answers the first record | |
| `POST completed` | `{id, attempt, txid, block, network_fee}` | answers the live record, in spec 1c section 5's order | `occurrence` |
| `POST reopened` | `{id, attempt, occurrence}` | answers the reopening record | `records` (1, or 3 for the three-record form) |
| `POST paid_twice` | `{id, attempt, txid, block, amount, network_fee}` | answers the live record | `occurrence` |
| `POST paid_twice_reversed` | `{id, attempt, occurrence}` | answers the first record | |
| `POST failed` | `{id, proof, network_fee}` | answers the live record | `occurrence` |
| `POST failure_reversed` | `{id, occurrence}` | answers the first record | |
| `POST cursor` | `{rail, feed, position}` | answers the first record | |
| `GET cursors?rail=` | | read | the newest journaled `position` of each feed on the rail, which the service needs after a restart |
| `POST cut` | `{asset}` | **allocates again**: the new pair replaces the outstanding one | `cut` (`generation`, `seq`), `owed`; no record, no `first` |
| `POST reconcile` | `{asset, cut, heights, holdings, final_unjournaled_in, final_unjournaled_out, foreign}` | **refused** (a second `reconciliation` of a cut is refused, not answered); `no_cut` when no pair is outstanding | `difference` |
| `GET journal` | | read | `launch`, `mainnet`, `rails` |
| `GET reference_price?asset=` | | read | `price`, `age_ms`; 503 `price` when no exchange price counts |
| `GET rail_state?rail=` | | read | `paused`, `closing`, `funding_stop`, `house`, `wallets` |
| `POST rail_pause` | `{rail, cause}` | answers the record of its cause while that cause is live; once a `rail_resumed` ends it, a call **writes a new record** | |
| `POST funding_stop` | `{rail, on}` | **refused**: spec 1c takes a `funding_stop` only when `on` changes the flag | |
| `POST authorize` | `{id, attempt, kind, destination, amount, inputs_or_nonce}` | answers the first record when its six terms are the same, whatever the token; other terms are **refused** | `fence` (the first record's) |
| `POST sweep` | `{rail, source, amount, client_id}` (plan 1zr) | answers the journaled request when every field is equal, before any other check; any other value is **refused** | |
| `POST top_up` | `{rail, destination, amount, client_id, sweep}` (plan 1zr) | as `sweep`, in one `client_id` space with it | |
| `POST execution_failed` | `{id, attempt, txid, block, gas}` (plan 1zr) | answers the attempt's live failed execution with the same `txid`, `block` and `gas`; others are **refused**; refused while the operation's rail is paused | `occurrence` |

On the operator listener:

| Call | Request | A second call |
| --- | --- | --- |
| `POST house_address` | `{rail, address}` | answers the first record |
| `POST suspense_credit` | `{identity, occurrence, account, operator, evidence}` | answers the first record |
| `POST house_adjust` | `{asset, amount, reason, evidence, nonce, operators}` | **refused**: the nonce is used |
| `POST limits_change` | `{limits, markets, nonce, operators}` | **refused**: the nonce is used |

`final_unjournaled_in` and `final_unjournaled_out` are spec 1c section 5's `in` and `out`, under
their record names. A service that lost the answer to a `broadcast` reads `watch` before it calls
again, so it does not write a second record for one broadcast.

- **`pending`** replaces the rail's display-only report. `deposits` is an array of
  `{identity, confirmations}` with the full identity of spec 1c section 4, so two equal transfers
  in one transaction differ by `k` and the token names the asset. `attempts` is an array of
  `{id, attempt, confirmations}`. At most 1,000 entries of each; more is 400. The report is held
  in memory, never journaled, dropped at a restart and when 5 minutes old (`fbx-budget`). An entry
  whose identity has a live journaled disposition is not shown as pending; one whose latest
  disposition was removed is.

**The journal, the price and the pilot rail calls** are what fbx-custody's spec 3a-3 needs from
this API (its section 10, "Needs another spec", items 1, 2, 4, 5 and 6; its section 6 gives their
first shapes). They read and write only what spec 1c and spec 1m's Rust already keep: no new
record kind, no change to replay or to encoding 4.

- **`journal`** takes no query parameter; any is 400. `launch` is the SHA-256 of the line of the
  journal's record at `seq` 1, as 64 lower-case hex: the value the record at `seq` 2 carries as
  `prev`, and in a mainnet journal spec 1c's launch hash ("Pilot signatures"). Every generation
  keeps it, and the writer reads that record from the journal for each call, so the answer is
  the same after a replay and after a snapshot restore. `mainnet` is whether the journal's rails are mainnet rails (spec 1m
  section 1, "One kind per journal"). `rails` is the rails of the terms in force, as the launch or
  the newest `format_upgrade` lists them: objects `{rail, minimum, token}` in that record's order,
  with that record's grammar; `[]` for a format-1 journal and for the faucet journal. The custody
  service checks `FBX_CUSTODY_JOURNAL` and `FBX_CUSTODY_RAILS` against this answer before its first
  `lease`.
- **`reference_price`** takes `asset`, one of `BTC`, `ETH`, `TRX` and `USDT`; any other value, a
  missing `asset` or another parameter is 400. Its candidates are spec 1 rule 3's two exchange
  prices: the last clearing price and the feed's mid. A candidate **counts** only while its own
  time is at most 5 minutes before now, spec 1m section 3's bound ("A price older than 5 minutes
  ... counts as no price"; `fbx-budget`), and at most 1 second after it, rule 3's bound for the
  feed. Now is the clock the order path reads, when the service task takes the call. While that
  clock is in a fault (spec 1 Records 7: the state in which a seal is skipped with reason
  `clock`), no candidate counts and the answer is 503 `{"code":"price"}`: no price is answered
  with an age placed from the last trusted reading. `price` is the **highest** candidate that
  counts, and `age_ms` its age in milliseconds, rounded up to the next whole one, so an age 1
  microsecond under 5 minutes is `300000` and never reads as younger than it is (0 when it is dated
  ahead or exactly now); with none
  counting the answer is 503 `{"code":"price"}`. `age_ms` is the age at the service task's
  reading, not when the answer reaches the caller, and it leaves out the time the request waited
  for the service task, which the exchange does not record. So **the custody service must** (its
  spec 3a-3, slice 7) add the time from sending its request to receiving the answer, on its own
  monotonic clock, to `age_ms`, compare the sum with the 5 minutes, and count the price as none
  when the sum is over. The highest is the safe
  choice: the service values holdings at this price, so a higher price raises the valuation and
  the funding stop comes on earlier, never later, and an older or lower candidate never hides a
  higher current one. This rule is the custody call's alone; the reference that orders and seals
  use stays rule 3's (the last clear while under 10 minutes old, else the feed's mid while under 10
  seconds old). The tick is 0.01 USDT for one whole BTC, so `price` is a decimal with two places
  (6,543,210 ticks is `"65432.10"`), and it is US dollars because spec 1m section 3 values a USDT
  at 1. Only `BTC` has a market, so every other asset is 503 `{"code":"price"}`.
- **`rail_state`** takes `rail`. On every journal: `house` is `{address, position}` for the rail's
  first journaled `house_address` (the lowest `seq` on the active chain), or `null` when it has
  none. Every journal but a mainnet one answers `paused` `[]`, `closing` and `funding_stop` false,
  and `wallets` `[]`: a test journal has no flags (spec 1c), and its pause of an asset is the
  writer's 409 on the writes it stops. On a mainnet journal the three flags are spec 1m section
  5's, as replay keeps them: `paused` is every cause of the current pause, in journal order, each
  `{cause, position}`: a `rail_paused` record's `cause`, `reconciliation` for a `reconciliation`
  record whose `difference` set the flag, and `region_loss` for a `region_loss_recovery`; each
  `position` is that record's, and a `rail_resumed` of the rail empties the list. `paused` is empty
  exactly when the flag is clear. `wallets` is the rail's owner inventory (spec 1m section 2), one
  `{address, state}` per address the journal names, by address, `state` one of `pending`,
  `active`, `suspended` and `removed` as replay holds it at the journal's head (a pending address
  turns active with the first record at or after its `active_at`).
- **`rail_pause`** takes `rail` and `cause`, one of `node`, `provider`, `uncertain_send` and
  `usdt_check`. `operator` is 400: that pause carries an operator's signature (spec 1c), and a
  custody certificate must not stand in for one (section 3, "Why the roles are apart"). The check
  and the write are one writer operation, in the service task's one turn: while a `paused` entry
  with this cause is live on the rail, the call answers its record with `first` false and writes
  nothing; otherwise the writer journals `rail_paused {cause, nonce, operators: [], rail}`, which
  spec 1c takes while the rail is paused already. The `nonce` is 128 random bits the exchange
  draws for the record, as it draws a generation id: spec 1c says a service-caused `rail_paused`
  consumes a nonce of the shared set but not who picks it, and the request carries none (3a-3's
  shape). Two calls for one cause sent together leave one record, and both answer it. A cause that
  comes back after a `rail_resumed` is a new record. A test journal refuses it: 409 `refused`.
- **`funding_stop`** takes `rail` and `on` (a JSON boolean). The writer journals `funding_stop
  {on, rail}` when `on` changes the rail's flag and refuses it otherwise, 409 `refused` writing
  nothing; the service reads `rail_state` first. A test journal refuses it too.

Where spec 3a-3 section 6 and this spec differ, this spec's rule holds: `paused` entries carry
their record's `position` (3a-3 lists causes only), so the service can tell a cause's record from
another; `house` names the first house address when a rail has several and `null` when it has
none (3a-3 assumes exactly one); `rail_pause` refuses `operator` as malformed (3a-3 does not
restrict the cause); and `reference_price` answers its price's age beside the price (3a-3 asks
for the price alone), while counting no candidate older than spec 1m's 5 minutes, so a stale
exchange price is no price and the funding stop comes on, as spec 1m section 3 and 3a-3 section
6g require.

**Authorization, origin, the prepared fence and the extended watch** are fbx-custody's spec 3a-3
needs 3, 7, 8 and 9. Like the calls above, they read and write only what spec 1c and spec 1m's Rust
already keep: `attempt_authorized`, the mainnet `origin` of a deposit disposition, the mainnet
`fence` of a `withdrawal_prepared`, and the authorizations that encoding 4 holds. No new record
kind, no change to replay or to encoding 4.

- **`authorize`** takes `id` and `attempt` (integers from 1 to 2^53 − 1), `kind` (`send`, `bump`
  or `cancel`), `destination` (an address), `amount` (a base-unit decimal string) and
  `inputs_or_nonce`, with spec 1c's "Inputs or nonce" grammar: an array of at least one outpoint
  `{txid, vout}`, `txid` 64 lower-case hex and `vout` from 0 to 2^32 − 1, sorted by `txid` then
  `vout` and distinct; or an integer from 0 to 2^53 − 1. A value outside that grammar is 400.
  Whether the rail takes outpoints or a nonce, and every other rule of spec 1c's "Authorization",
  is the writer's: a refusal is 409 `refused`. The writer journals `attempt_authorized {amount,
  attempt, destination, fence, id, inputs_or_nonce, kind}` with `fence` the call's `token`, so
  spec 1c's "Fencing" holds: tokens only rise, and a stale holder's call is 409 `lease` before the
  writer sees it. The answer is `{position, first, fence}`.
  **The repeat.** When an `attempt_authorized` with the call's `id` and `attempt` is journaled,
  the call is matched on its six terms alone, before any other check of the writer: the same terms
  answer that record's position and its own `fence` with `first` false and write nothing; other
  terms are 409 `refused` and write nothing. The token is not one of the terms, so after a takeover
  the new holder's repeat answers the old holder's record and fence, and so does a repeat after a
  snapshot restore, a replay, a pause of the rail or a later attempt. The check and the write are
  one writer operation in the service task's one turn, so two calls with the same new terms sent
  together leave one record, and both answer it. A test journal refuses it: 409 `refused`.
- **`credit`'s `origin`.** On a mainnet journal the body may carry `origin`, with spec 1c's
  "Origin" grammar: an array of at least one entry, `null` at most once and first, then addresses,
  sorted and distinct; on an Ethereum rail exactly one entry, an address. A value outside that
  grammar is 400. An input whose previous output pays from no address is that `null` (spec 1c;
  3a-3's need 15): spec 1c takes such a deposit to suspense as `unknown_origin`. The writer records
  `origin` on a new `deposit_credited` or `deposit_suspense`, the two kinds that carry it in a
  mainnet journal, and refuses either without one: 409 `refused`, writing nothing. It records none
  on `house_funded`, `foreign_received` or `deposit_quarantined`. A repeat answers the live record,
  with or without `origin`, as before. So the custody service sends `origin` with every mainnet
  credit (3a-3's need 7). On a test journal `origin` is not a field of the call: a body with it is
  400, checked after the rail's 400 and before the lease. Spec 1c refuses `origin` in a test
  journal's records, and section 3's "Shape" makes a field the call does not have a 400, so the
  service learns of its mistake from the shape and not from a writer refusal.
- **`prepared`'s fence.** On a mainnet journal the writer journals `withdrawal_prepared` with
  `fence` the call's `token` (spec 1c, "Fence"); the request gains no field. After a takeover the
  call carries the new holder's token, which is above every journaled fence, so spec 1c's rule that
  no fence falls below the highest journaled holds. A repeat is matched on `kind`, `tx`, `txid`,
  `change`, `network_fee` and `expiry` (spec 1c, "Preparation"), not on the token, and answers the
  first record with its own `fence`. A test journal's `withdrawal_prepared` has no fence, as
  before.
- **`watch`'s authorizations.** On a mainnet journal each withdrawal of `watch` also has
  `authorizations`: every `attempt_authorized` of it, prepared or not, by `attempt` rising, each
  `{attempt, kind, destination, amount, inputs_or_nonce, fence, position, live}`. The terms and
  `fence` have the record's grammar, `position` is the record's, and `live` is whether replay
  holds the attempt live (spec 1c section 4, "Authorization": it could still be mined). The writer
  holds these in encoding 4, so the answer is the same after a snapshot restore and a replay. A test
  journal has no authorizations, and its `watch` keeps the shape it had, without the field: spec
  1c section 5 adds it in a mainnet journal only.
- **`watch`'s resolutions.** On a mainnet journal a withdrawal whose replay holds a resolution
  also has `resolutions`, in journal order, each `{attempt, occurrence, decision, position,
  two_key, live}`. `decision` is the record's `outcome` (`paid` or `not_paid`), `position` is the
  `attempt_resolved` record's, `two_key` says both operators signed it (plan 1zo), and `live` is
  whether replay still holds it. The field is additive: a withdrawal without a resolution keeps
  the shape it had, and a client that does not know `resolutions` parses the view unchanged.

Where spec 3a-3 and this spec differ on these four, this spec's rule holds. `watch` answers each
authorization's `attempt` and `live` beside 3a-3's terms, position and `fence`, because spec 1c
section 5 asks for them and a restarted service needs `live` to tell which attempts it must still
treat as live. `origin` is not a field on a test journal (3a-3 names it on a mainnet journal and
leaves test journals open; spec 1c refuses it there), and on a mainnet journal the writer, not
the shape, refuses a new credit or suspense entry without it, so a repeat that the service sends
without `origin` still answers its record. A repeated `authorize` is matched before any other
writer check (3a-3 does not say when), as spec 1c matches a repeated `withdrawal_prepared`, so a
repeat after a pause still answers. `authorize` answers `position` and `first` beside 3a-3's
`fence`, as every write does, and a test journal refuses it (3a-3 runs a test journal with no
authorization between plan and sign).

**Plan 1zr (pilot-rules journals: mainnet and rehearsal).** The custody listener gains
`POST /internal/v1/sweep {rail, source, amount, client_id}`, `POST /internal/v1/top_up {rail,
destination, amount, client_id, sweep}` and `POST /internal/v1/execution_failed {id, attempt, txid,
block, gas}`; the operator listener routes none of them. A sweep or top-up whose `client_id` a
house operation holds is answered with that record when every field is equal and refused when one
differs. `completed` and `paid_twice` take `gas` on an Ethereum rail. `authorize`, `prepared`,
`broadcast`, `sent`, `failed`, `failure_reversed`, `reopened` and `paid_twice_reversed` take a house
operation's `id`. `withdrawals(rail)` and `watch(rail)` list house operations beside withdrawals,
each with its `kind`, and `watch` lists failed executions. `address_requests(rail)` returns the
index the writer will take; `address` takes that `index` with a `nonce` and both operators'
signatures (spec 1c section 4, plan 1zr) and refuses a stale index, so the caller reads again. A
test journal keeps every shape above. As built in plan 1zr's slice S6: `gas` on `completed` and
`paid_twice`, and `gas` on each spender of `failed` (gas for our attempt whose gas no live record
booked, null otherwise), are present-only fields of a pilot-rules journal's call, 400 on any other
journal, checked before the lease; `address_requests` answers `index` (null on a Bitcoin rail) in
a pilot-rules journal only; the signed `address` call carries `index`, `nonce` and `operators`
together, and a call equal to the bound record answers it; `watch` and `withdrawals` give each
house operation its `kind` (`sweep` with `source`, `top_up` with `sweep`), outcomes and spenders
whose records carry gas their `gas`, and `watch` each operation with a failed execution its
`executions`, in a pilot-rules journal only; an entry without any of them keeps the shape it had,
byte for byte (plan 1zo's guarantee), so an entry without `kind` is a withdrawal.

## 4. The custody lease

One custody service writes at a time (spec 3, "One custody service runs at a time"; spec 1m
"Fencing").

- **State.** One row in the journal database: `custody_lease(token bigint, holder uuid)`. It is
  written only through a database function that first checks the writer's own lease `FOR SHARE`,
  as every journal write does. **Every** `lease` call that succeeds, a renewal too, runs that
  function. So a writer that lost its own lease can neither grant nor renew: it cannot keep an old
  holder alive from memory while its successor grants a new one. The expiry is held in the service
  task's memory on its monotonic clock.
- **`lease {holder}`.** `holder` is a random 128-bit id the service picks at its start.
  - The row's holder asks, at any time: granted, the token unchanged, the expiry set to the lease
    length from now.
  - Another holder asks while the lease is live: 409 `held`, nothing changed.
  - Another holder asks, and the lease has expired or there was never one: the token rises by
    one, the row takes the new holder, the expiry is set.
  - **After a start.** The service task starts with no expiry in memory. Until one lease length
    has passed since this writer took its own lease, it treats the row's holder's lease as live:
    another holder is 409 `held`. Every grant and renewal an earlier writer gave was committed
    before this writer took over, so by then the earlier holder's lease has ended by its own
    clock too.

  The lease length is 30 seconds and lives in `fbx-budget`; the service's configuration carries it
  so a test can shorten it, and the server binary always passes the constant.
- **The answer and the caller's clock.** The answer is `{token, lease_ms}`, `lease_ms` the full
  lease length. The exchange starts the lease when its service task handles the call. The caller
  must count `lease_ms` from its own monotonic time **before it sent the request**, and must drop
  an answer that arrives after that deadline. The caller's deadline is then never later than the
  exchange's expiry, whatever the delay either way. The exchange never tells a caller how long is
  left. (The custody service's side of this rule is tested in slice 5.)
- **Fencing.** Every custody write (`address`, `credit`, `removed`, `prepared`, `broadcast`,
  `sent`, `completed`, `reopened`, `paid_twice`, `paid_twice_reversed`, `failed`,
  `failure_reversed`, `cursor`, `cut`, `reconcile`, `pending`, `rail_pause`, `funding_stop`,
  `authorize`, and plan 1zr's `sweep`, `top_up` and `execution_failed`)
  carries `holder` and `token` in its body (section 3, "Shape"). The
  service task checks them against the row and the unexpired lease and then runs the write,
  without taking another command in between: the task is the only place leases are granted and
  custody writes run, so a grant can never fall between a write's check and its commit. A write
  with a stale or expired pair is 409 `lease` and writes nothing. Reads need no lease. Operator
  calls need no lease.
- **A stale exchange.** A writer that lost its own lease cannot commit (spec 1), so it can neither
  grant or renew a custody lease nor journal a custody write.
- **What this does not stop** is spec 1m's to handle: a transaction signed inside a lease and
  broadcast after it (the 10-second margin, the 5-second signing bound, `attempt_authorized` and
  the fence token inside records there).

## 5. Build or buy

| Need | Existing tool | Choice |
| --- | --- | --- |
| Mutual TLS | `rustls` `WebPkiClientVerifier` with `axum-server` (in the tree) | use it; a TLS sidecar (stunnel, ghostunnel, Caddy) was the alternative, refused because the process then cannot tell an authenticated peer from a local one |
| Roles | one CA and listener per role | use it; reading a role from a certificate field needs an X.509 parser in the request path for a two-client pilot |
| Bitcoin address validity | `bitcoin` crate (`Address::require_network`) | use it |
| Ethereum checksum | RustCrypto `sha3` | use it for EIP-55; `alloy-primitives` fails cargo audit through `ruint`'s locked optional dependencies, as in spec 3b |
| Tron address | `bs58` with `check` | use it |
| Lease | the writer's lease pattern in `fbx-io` | reuse the pattern; a separate lock service (etcd, Consul) adds a system for one row |

## Done when

Each is a test named for its outcome, and each fails without its code.

1. **An address appears only inside the verified run.** With the `deposit_address` record
   journaled but past the backup position, the route says `pending`; once the position passes it,
   `ready` with the address; with a position older than 5 minutes, after it, of another
   generation, or missing, or with no trusted time, `pending` again.
2. **The check is the last step.** An answer held for the archive while the position goes stale,
   and one held while a recovery changes the chain, are each released as `pending`.
3. **The holder takes only a checkpoint of this chain and this bucket.** A checkpoint naming
   another bucket, another generation, a hash that is not the record's at that position, a
   position behind the held one, or a time after the trusted time is refused and the held position
   stays; a recovery drops the held position.
4. **The address is still gated after a restore.** After a snapshot restore and after a recovery,
   the bound address is shown only once its record's position on the active chain is inside the
   run.
5. **Asking twice queues once, and writes nothing.** Two asks before an address exists leave one
   queue entry and the journal's head unchanged.
6. **Bad rails are refused:** an unknown rail and a gas rail answer 400 `rail` on each route that
   takes one.
7. **A withdrawal is requested once.** A valid request answers 201 and its id; the balance shows
   the hold; the same `client_id` with the same terms answers 200 with the same id and writes
   nothing; with a different `to`, `amount` or rail, 409 `client_id` and nothing written.
8. **The answer waits for the whole transaction.** With the archive stopped after the
   `withdrawal_requested` record and before its `balance`, the request's answer is not given; it
   is given once the `balance` is acknowledged.
9. **Each refusal of the table** answers its status and code and leaves the journal's head where
   it was, one test row per table row, with the address cases per network: a mainnet address on a
   testnet rail, a bad checksum, a mixed-case Ethereum address with a wrong EIP-55 checksum, the
   zero address, a Tron address with a wrong version byte. A request made after a shortage is
   reconciled is 503 `paused`; after the shortage clears it is taken.
   **The order holds,** one test case for each of these pairs, which are the ones that can hold
   together (a repeat is never a conflict, and the last row never joins a refusal): an unknown
   rail with a bad amount answers `rail`; a bad address with a bad amount, `address`; a bad amount
   with a `client_id` out of range, `amount`; a taken request sent again while the asset is
   paused, while the account is frozen and while the day's limit is spent answers 200 with the
   first id each time; a conflicting reuse while paused, and while frozen, answers 409
   `client_id`; a paused asset with a frozen account, `paused`; a frozen account asking above its
   `available`, `frozen`; above `available` and past the gross-flow bound, `insufficient`; past
   the gross-flow bound on an earlier UTC day, `limit`; an earlier UTC day and past the daily
   limit, `clock`. The two gross-flow cases are proven on the writer's state, where a flow near
   the bound can be set (as its own tests do); the rest over HTTP.
10. **Two conflicting requests cannot both land.** Two requests sent together with one
    `client_id` and different terms: one is 201, the other 409, and the journal holds one
    `withdrawal_requested`.
11. **Withdraw needs the withdraw permission:** a read key and a trade key are refused 403 `scope`
    on `POST` and `DELETE`, and their nonces are spent; a session without CSRF is refused on
    `POST` and `DELETE` and served on the three `GET` routes; a session below AAL2 is refused on
    all five.
12. **Only the owner cancels:** another account's id answers 404 and the withdrawal stays
    `requested`; the owner's cancel returns the hold; a cancel after `withdrawal_prepared` is 409.
13. **The lists tell the truth.** After a credit, a removal, the same transfer included again, a
    suspense entry at the account's address, that entry credited to another account, a pending
    report holding two equal transfers of one transaction, a request, a prepared and sent attempt
    and a completion: `GET /v1/deposits` and `GET /v1/withdrawals` show exactly the entries and
    states above; the suspense entry credited away shows to the credited account and not to the
    address's owner; the re-included transfer shows once; both pending transfers show; a pending
    transfer disappears when its disposition is journaled; a removed transfer reported
    again shows as pending beside its `removed` entry. The same answers come back after a snapshot
    restore, each suspense entry's `reason` and a `wrong_asset` entry's `asset` included.
14. **Paging neither repeats nor skips a settled entry.** With entries sharing a block height and
    a transaction, reading by `next` gives each entry once, in order; a withdrawal requested
    between two pages changes no later page; a bad cursor is 400.
15. **Each listener serves only its own routes:** the public, custody and operator listeners
    each answer 404 for the other two's routes. The acceptance matrix holds **one list** of the
    internal calls: every call of section 3, the operator's four and the verifier's two (spec 1n),
    each with its listener, method, path, lease rule, the kind of record it journals and its
    repeat rule. The list equals, both ways, the calls the custody, operator and verifier routers
    route, as each router's own build lists them (the routers the binary serves, not a second
    list); and over the binary's four listeners, each internal one on mutual TLS, every listed call
    is served on its own listener and answers 404 on the other three, or 405 where that listener
    routes the same path under another method
    (`every_internal_call_is_registered_only_on_its_listener`).
16. **Only a role's own clients connect.** No client certificate, a
    self-signed one, and one from the other role's CA each fail the handshake on each listener; a
    certificate from the listener's CA is served. One CA file given for both roles, two
    different files holding the same CA, a bundle sharing one CA with the other file, and two
    certificates of one CA key each stop the start, naming both settings. A client whose
    certificate comes from an intermediate CA that both roots signed, sending that intermediate,
    fails the handshake on both listeners. A listener configured without its CA, the certificate
    or the key stops the start, on a loopback address too: no listener ever answers plain HTTP.
17. **One holder at a time.** A second holder's `lease` is 409 while the first is live; after the
    first expires the second gets a higher token; the first's next write is 409 `lease` and the
    journal's head is unchanged; the same holder renewing keeps its token. **Every fenced call is
    fenced:** each call of item 15's list that section 4 fences, `pending`, `cut`, `reconcile` and
    the pilot writes among them, sent with a body its shape takes, is 409 `lease` and leaves the
    journal's head and the lease row where they were: before any lease is granted, with the first
    holder's pair after a second holder took over, and with the second holder's pair once its
    lease expired. The calls the list marks fenced are exactly section 4's nineteen, by method and
    path (`every_fenced_call_rejects_a_missing_stale_or_expired_lease`).
18. **A restart does not shorten a lease.** After the exchange restarts, another holder is 409
    `held` until one lease length after the start, and then gets a token above every earlier one;
    the earlier holder may renew at once and keeps its token.
19. **A fenced writer neither grants nor renews.** With the writer's own lease taken by another
    writer, a renewal by the row's holder and a grant to a new holder both fail, and the row is
    unchanged.
20. **The lease answer is the whole length:** `lease_ms` equals the lease length, and a write sent
    with the pair just after the exchange's expiry is 409 `lease`, for every fenced call of item
    15's list (`every_fenced_call_rejects_a_missing_stale_or_expired_lease`).
21. **A grant cannot split a write.** With a write paused between its lease check and its commit,
    a `lease` call from another holder waits; the write commits; then the grant happens.
22. **Every call round-trips, by its own repeat rule.** For each call of section 3, one test drives
    it over its listener. A call that journals a record (every `POST` but `lease`, `pending` and
    `cut`) writes the record the writer's own test expects and answers its position and extras; a
    second identical call does what its row says (answers the same position with `first` false and
    writes nothing; or writes another record; or is refused). The three that journal nothing are
    checked by their own answers: `lease` as items 17 to 21 say; `pending` answers 200 `{}`, leaves
    the journal's head where it was, and a second report replaces the first in `GET /v1/deposits`;
    `cut` answers a position and `owed` with no `first`, leaves the head where it was, and after a
    second `cut` a `reconcile` naming the first pair is refused and writes nothing. Each `GET`
    answers what its row says. Without the lease a custody write is 409 and writes nothing; a body
    with an unknown field, a missing field and a value outside its grammar is 400 each, and so is a
    custody write without `holder` or `token` and an operator call that carries them. **The matrix
    runs every journaled call** of item 15's list, in the list's order: on a test journal each call
    that journals a record there, and on spec 1c section 7's mainnet journal the three pilot writes
    with `prepared` and `broadcast`, whose mainnet rules differ. While the archive is cut the answer
    is held after its record is committed; once the archive is back the answer is 200 with `first`
    true, its `position` is the new record, that record is of the call's kind, and the public
    watermark is at or past the head the call left. A second identical call then does what its row
    says: answers that position with `first` false and writes nothing; writes another record (a
    test journal's `broadcast`); or is 409 `refused` and writes nothing (`reconcile`,
    `funding_stop`, `house_adjust`, `limits_change`). `pending` and `cut` are each sent twice, and
    neither moves the head. The second `pending` replaces the first in `GET /v1/deposits`. The
    second `cut`, sent after a `cursor` journals a record, answers a new pair with no `first`, and
    a `reconcile` naming the first cut's pair is then 409 `refused` and writes nothing. The matrix's custody lease is the server's own
    30-second lease from `fbx-budget`
    (`every_journaled_call_returns_its_record_and_waits_for_its_watermark`). The matrix checks
    presence, listener, fencing, the repeat rule and the watermark; each call's own behaviour
    stays in its own test above.
23. **A repeat after a restore answers the same position:** for one call of each "answers the
    first record" row, after a snapshot restore.
24. **`verified_run` fails closed:** 503 with no position, a stale one, or one of another
    generation; under `primary` it follows the acknowledged position. While the clock cannot be
    trusted it is 503 `clock`, never `backup`, so a `backup` answer means the backup is behind.
25. **A pending report is display only:** it changes no balance and no record, it shows in
    `GET /v1/deposits`, and it is gone after 5 minutes and after a restart; a report of 1,001
    entries is 400.
26. **A mainnet journal refuses `backup_position = "primary"`** at start, before it writes. The
    binary first reads the journal's record at `seq` 1, in a read-only transaction on the API's
    read connection. It does so before it installs the key store, takes the writer's lease or
    starts the writer. If that record is a launch with mainnet rails (spec 1m section 1, "One kind
    per journal") and the position source is not `verifier`, the start stops and names
    `FBX_BACKUP_POSITION`. Here "writes nothing" means four things stay as they were: the
    journal's rows, the writer's `lease` row, the `custody_lease` row and the key store's fence.
    The same settings on a format-2 test journal start and serve
    (`the_binary_refuses_primary_on_a_mainnet_journal_before_it_writes`). The API's own start
    (`App::start`) checks again, as its first step. On spec 1c section 7's mainnet journal it
    refuses `primary` and refuses no source at all, and the same journal then starts with
    `verifier`. A test journal starts with `primary`
    (`mainnet_refuses_primary_backup_position_at_start`).
27. **The journal names itself.** `GET journal` answers the hash of the record at `seq` 1,
    `mainnet` and the rails in force: false and the launch's rails on a test journal after a
    snapshot restore, true and the three mainnet rails on spec 1c section 7's mainnet journal after
    a replay; a query parameter is 400 (`journal_returns_launch_hash_mainnet_and_rails`).
28. **The custody price is the highest exchange price that counts, per whole BTC, or 503.** With
    the feed's mid at 6,543,210 ticks the price is `"65432.10"`, at 7 ticks `"0.07"`, each with its
    age; a quote 10 seconds old still counts; with no quote, a quote 5 minutes and 1 microsecond
    old, one more than 1 second ahead, and for `ETH`, `TRX` and `USDT`, it is 503 `price`; a fresh
    quote serves again; a bad or missing `asset` is 400
    (`reference_price_is_in_dollars_per_whole_asset`,
    `reference_price_fails_when_no_usable_price_exists`). On the service, with an injected clock
    and feed: a clear exactly 5 minutes old counts and one 5 minutes and 1 microsecond old does
    not (`custody_price_counts_a_clear_only_while_it_is_at_most_five_minutes_old`); a stale low
    clear beside a fresh higher feed answers the feed, a fresh low clear beside a fresh higher feed
    answers the feed, a fresh higher clear beside a fresh lower feed answers the clear, and both
    stale is no price (`custody_price_is_the_highest_candidate_that_counts`). Over HTTP, with
    a fresh quote: while the clock is in a fault the answer is 503 `price`, and once the fault
    clears it is the fresh price again
    (`reference_price_is_unavailable_while_the_clock_is_in_a_fault`). A quote 5 minutes less 1 microsecond
    old answers `age_ms` `300000` (`reference_price_is_in_dollars_per_whole_asset`); the answer
    rounds an age up, 1 microsecond to 1 and 0 to 0
    (`a_price_age_is_rounded_up_to_the_next_whole_millisecond`).
29. **Reads need no custody lease.** With no lease granted, and while another holder's lease is
    live, `journal` and `reference_price` answer 200 and the journal's head and the lease's token
    stay where they were (`journal_and_price_reads_need_no_custody_lease`).
30. **`rail_state` tells the rail's flags, causes, house and wallets.** On the mainnet journal
    through its recovery, then a reconciliation with a difference, after a snapshot restore: every
    rail paused by `region_loss` at the recovery's position, `BTC/bitcoin` also by
    `reconciliation` at that record's, `USDT/ethereum`'s earlier `uncertain_send` gone with its
    resume; each rail's house address at its record's position; the wallets in their states, a
    removed one and a suspended one included. After the journal's `rail_closing`, replayed,
    `closing` is true and `paused` empty. On a test journal: no flags, no wallets, the house
    address and its position, `null` on a rail without one, the first of two house addresses; an
    unknown rail is 400 (`rail_state_returns_current_causes_house_position_and_wallets`).
31. **A pause is one record per live cause.** After a snapshot restore a call for a live cause
    answers its record with `first` false and writes nothing; two calls for a new cause sent
    together leave one `rail_paused` and both answer it; without the lease, with `operator`, and
    on a test journal nothing is written (`rail_pause_atomically_repeats_a_live_cause`). After a
    `rail_resumed`, the same cause writes a new record with a nonce of its own and no operators,
    and its repeat answers that record (`a_cause_after_resume_creates_a_new_pause`).
32. **A funding stop changes its flag once.** `on` true writes a `funding_stop` and `rail_state`
    shows it; the same call again is 409 `refused` and writes nothing; `on` false writes the
    second record and a repeat is refused; without the lease, and on a test journal, nothing is
    written (`funding_stop_changes_once_and_refuses_a_repeat`).

33. **An authorization answers its first record whoever holds the lease.** On the mainnet journal
    with a withdrawal requested and not yet authorized, two `authorize` calls with the same terms
    sent together leave one `attempt_authorized`, whose body is the six terms and the token as
    `fence`; both answer it, one with `first` true. After a second holder takes the lease with a
    higher token, the same terms answer that record's position and the first token as `fence`,
    with `first` false and the head unchanged; the first holder's call is 409 `lease`. After the
    exchange restarts and replays, the second holder's repeat answers the same
    (`authorization_repeats_original_terms_and_fence_after_takeover`).
34. **Changed terms write nothing.** For a journaled `(id, attempt)`, a call that changes `kind`,
    `destination`, `amount` or `inputs_or_nonce` (other outpoints, or a nonce for outpoints) is 409
    `refused`; a stale token is 409 `lease`; an unknown field, a missing one, an amount that is
    not a base-unit decimal, an unknown kind, an empty, unsorted or repeated outpoint list and a
    nonce past 2^53 − 1 are 400; a test journal is 409 `refused`. Each leaves the head where it was
    (`authorization_refuses_changed_terms_without_writing`).
35. **A mainnet credit records its origin, and a preparation records the current token.** On the
    mainnet journal a credit with an owner wallet as `origin` writes `deposit_credited` with that
    `origin`; one whose `origin` starts with `null` writes `deposit_suspense` `unknown_origin` with
    it; one to the house address writes `house_funded` without it; a new credit without `origin`
    is 409 `refused`; an `origin` with `null` not first, unsorted, repeated, empty or not an array,
    and one of two entries or `null` on `USDT/ethereum`, are 400; on a test journal a credit with
    `origin` is 400. After a second holder takes the lease, its `prepared` of the attempt the first
    holder authorized writes `withdrawal_prepared` with the second token as `fence`; the same call
    again answers that record with `first` false, and the first holder's is 409 `lease`. Each
    refusal leaves the head where it was
    (`mainnet_credit_records_origin_and_prepared_records_current_fence`).
36. **`watch` shows every authorization, prepared or not, and a restore keeps it.** On the mainnet
    journal, after a second holder authorizes a withdrawal that is not prepared, `watch` shows it
    with its terms, position, `fence` and `live` true, and shows the completed withdrawal's
    prepared authorization with `live` false. After a snapshot restore `watch` answers the same, and
    the authorization's repeat answers its position and `fence` with `first` false
    (`watch_includes_unprepared_authorizations_and_survives_restore`).

The new calls are in the protocol type matrix too: unknown, missing and bad fields are malformed,
and the writes need `holder` and `token`, `authorize` among them; a bad `origin` is malformed
(`unknown_missing_and_invalid_fields_are_malformed`,
`custody_writes_require_holder_and_token_and_operator_calls_reject_them`).

## Left to other specs

Rate limits (1k B6). The verifier and the route it submits to (1n). Enrolment, the owner
inventory, the rail flags' records, `attempt_authorized` and the fence token inside records (1m). The custody
service itself, with its side of the lease clock rule (spec 3, slice 5). Bounding `watch` (spec 1c
section 8).
