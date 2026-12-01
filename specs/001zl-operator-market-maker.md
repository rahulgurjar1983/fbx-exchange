# Plan 1zl: an operator market maker and the reference integration for systematic traders

Status: draft plan, round 5 (Codex rounds 1 to 3; owner decisions of 2026-11-30). No code. Tier
B for the bot; tier A for anything that touches signing, the journal or replay (section 9).
Source: the owner, 2026-11-29: run an operator market maker so the market shows depth, and "set
it up using the ccxt, or hummingbot, or other frameworks to enable showing how other systematic
traders can be onboarded". Read at fbx-exchange `origin/main` b1ebc784 and fbx-ccxt `origin/main`
e53035c. No cargo was run. "Spike" marks a third-party answer pinned on 2026-11-30.

## 1. Two jobs

Give the pilot honest, labelled test liquidity, and be the reference integration: an outside
trader connects with a standard framework and a short guide.

## 2. What exists today

**fbx-ccxt has no client code** (`git ls-tree -r --name-only origin/main`: README and doc
checks); its closed plan (PR #2) is on branch `spec/ccxt-client`.

| Exchange API | State | Evidence |
| --- | --- | --- |
| Trading keys (HMAC-SHA256; `read`, `trade`, `withdraw`) | **exists** | `crates/fbx-api/src/signing.rs:76`; `keys.rs:25-32`; `http.rs:2399-2416` |
| Orders, cancel-all, open orders, history, faucet; 20 requests a second per account | **exists** | `http.rs:2376-2398`; `specs/001-api-and-accounts.md:336-349` |
| One order, fills (1r slice A, #145); public `batches`, `trades`; candles | **missing** | `specs/001r-order-views.md` |
| Rule 14 liquidity label | **missing** | `git grep -n -i liquidity -- crates deploy` finds nothing |

Seals: 500 ms on the pilot (`deploy/aws/compose.pilot.yaml:29`).

## 3. Build or buy (searched 2026-11-29 and 2026-11-30)

| Option | Licence | Fit | Effort |
| --- | --- | --- | --- |
| **CCXT**, own Python subclass | MIT ([LICENSE](https://raw.githubusercontent.com/ccxt/ccxt/master/LICENSE.txt)) | REST; `has` marks each method true, `'emulated'` or false ([Manual](https://raw.githubusercontent.com/ccxt/ccxt/master/wiki/Manual.md)) | M |
| **Freqtrade** | GPLv3 | needs a book or ticker ([common.py](https://raw.githubusercontent.com/freqtrade/freqtrade/develop/freqtrade/exchange/common.py)) | unproven |
| **Hummingbot** | Apache 2.0 | own WebSocket connector ([CLOB](https://hummingbot.org/connectors/clob/)), quotes off a book mid | L, unproven |

**Decision.** CCXT first, as `fbx-ccxt`; the bot is a small strategy on it. Freqtrade and
Hummingbot wait for pinned spikes (C9, C10). The timer follows Kraken's `CancelAllOrdersAfter`
("0" turns it off; on lapse all orders are cancelled;
[Kraken](https://docs.kraken.com/api/docs/rest-api/cancel-all-orders-after)); flood limits use
stock Caddy and nftables (7.6).

## 4. What the adapter exposes, honestly

Nothing about the open batch is public (`001-crypto-batch-demo.md:346-351`); outcomes publish at
"segment confirmed" (`:385-395`).

| ccxt | Answer |
| --- | --- |
| `fetchOrderBook` | **`has` false**: there is no current book |
| `fetch_batch_curves(limit)` (FBX only) | confirmed batches' cumulative `D(p)` and `S(p)`, named historical |
| `fetchTicker` | `last` and 24 h figures from clears; `bid`, `ask` `None` |
| `fetchTrades`, `fetchOHLCV` | trade reports (`side` `None`); candles only where a clear happened |
| `fetchOrder`, `fetchMyTrades` | 1r slice A |

## 5. Operating policy for the operator bot (approved by the owner, 2026-11-30)

1. **Ownership is disclosed.** The page and guide say the exchange runs a bot on test funds,
   priced from Coinbase and Kraken, which can set the batch price and may trade with staff.
2. **It never crosses the outside mid.** Bid ≤ `m(1 − w)`, ask ≥ `m(1 + w)`.
3. **It withdraws on divergence.** If our reference is more than 1% from `m`, it cancels all and
   quotes again only within 0.5%.
4. **One commitment per batch.** It changes quotes only from 100 ms after a confirmed outcome, at
   most once per batch, and never cancels inside a batch to dodge a fill. **Safety stops may
   cancel at once** (divergence, a stale or split outside price, a limit trigger, the kill
   switch); each is logged and counted, and the page says so.
5. **No speed or location edge.** It runs off the exchange's host, through the public address and
   the same limits as anyone.

**What remains.** In a thin market a resting bot quote can make a tester's limit the clearing
price (rule 9, `001-crypto-batch-demo.md:226-242`) anywhere in the 10% band. The bound is in size: 2 × 0.005 BTC per side per batch, and its balance. Rule 4
removes the cancel edge, not the pricing edge.

## 6. The bot

### 6.1 An ordinary client

- `fbx_ccxt.maker` uses public routes and its own account's signed routes only.
- **Server gate** (E1): lists `FBX_CERT_LIQUIDITY_ACCOUNTS` and `FBX_OPERATOR_ACCOUNTS`; start
  fails closed if either is malformed, a liquidity account is not an operator account, or the
  liquidity list is not empty in production (`main.rs:474`) or on a mainnet journal
  (`crates/fbx-server/src/book.rs:579`).
- **Bot gate**: it starts only in `certification` or `local` (X1), as the one labelled account
  (E1), with its X2 timer armed.
- **No privilege**: no exchange secret on its host; egress to the public address, Coinbase, Kraken
  and NTP only. That no person feeds it private information stays an organisational control.

### 6.2 Price source

Coinbase's BTC-USDT mid (ccxt `coinbaseexchange`), under 2 s old, checked against Kraken's
ticker. Over 0.5% apart or 5 s old: cancel and pause.

### 6.3 Exposure and limits

Rule 6 reserves funds on acceptance (`001-crypto-batch-demo.md:155-157`), so the bot never loses
more than its account holds. Per side: one live quote and at most one order pending.

| Setting | Default | From |
| --- | --- | --- |
| size | 0.005 BTC a side | ≈ 297 USDT at 59,460 (`specs/001zj-price-hints.md:13`) |
| width `w` | 0.5% | C7 measures it |
| inventory | ±0.04 BTC from start | ±0.05 BTC worst case |
| loss trigger | 300 USDT marked to `m`, per UTC day | 0.05 × 10% × 59,460 ≈ 297 |
| requests | 6 a second, 10 peak | limit 20 |

These limits live in the bot until the format 3 plan (section 8).

### 6.4 Funding

One faucet claim a UTC day, like anyone (`specs/001za-tester-funds-on-rails.md:16-21`); no grant.

### 6.5 Stopping

1. Stop quoting (SIGTERM, stop file, trigger, divergence).
2. Cancel-all with the bot's own key.
3. Resolve unknown places by `client_id` and queued cancels by the next outcome, until no orders
   are open at a confirmed watermark.
4. Only then, if retiring, disarm X2 and revoke the key: revoking cancels nothing
   (`001-api-and-accounts.md:251`).

Dead-man: X2 at 30 s, re-armed every 10 s. Host gone: the timer cancels; the operator can also
run `check/liquidity_stop.py` elsewhere with a second trade key.

### 6.6 Page and monitoring

The page shows the disclosure, the outside mid and the bot's 24 h share. Alarms (#255): loss, an
off-market order, divergence, a 401 or 429, a lapse.

## 7. Controls every systematic account gets

The owner, 2026-11-30: "cancel on disconnect, mass cancellation of all their open orders, order
and trade drop copy, configurable price collars, configurable pre trade limits, uat and prod
environment segregation", and "denial of service control. At the server level, we must protect
against a single client sending a flood of packets. The client may want to set tighter limits for
themselves."

**Rule.** A control ships here only if it changes no record. A `cancel_all` holds exactly
`cancelled` and `queued` (`crates/fbx-journal/src/kinds.rs:771-776`); an `order_accepted` holds no
key (`kinds.rs:711-714`).

| Control | Today | Here, no format change | Format 3 plan |
| --- | --- | --- | --- |
| Cancel on disconnect | missing | X2 timer (7.1) | journaled lapse origin |
| Mass cancel | whole account; `op` refused (`http.rs:5604-5611`) | X3: `op` in the key store (7.2) | by side, key or tag |
| Drop copy | history by position | X4 (7.3) | none |
| UAT and production | `FBX_ENVIRONMENT` only | X1 (7.4) | none |
| Price collar | the 10% band only | client-side in the adapter | X5 |
| Pre-trade limits | exchange-wide (`001-crypto-batch-demo.md:37-41`) | X6a: per-key request rate (7.5) | X6, X6b, order size |
| Flood | per-address and per-account buckets | X7 (7.6) | none |

### 7.1 X2: the cancel-after timer (the owner's hard gate)

**Shape.** The timer is an automated client. Its state is in the key store, the API's Postgres
database (`FBX_KEYS_URL`, `main.rs:8`; keys, accounts and addresses, `crates/fbx-api/migrations/V1`
to `V9`; no limits, which are journaled). A lapse is one writer request, "cancel-all and hold",
whose only record is an ordinary `cancel_all`. One timer per account; a lapse cancels all its
orders, since orders do not record their key.

**Why replay stays exact.** Replay turns a `cancel_all` record into `Request::CancelAll(account)`
(`crates/fbx-server/src/replay.rs:918`) and calls the book directly (`replay.rs:778`), not
`Writer::handle`; the records must equal the journal's "field for field and hash for hash"
(`replay.rs:19-24`). The engine's `cancel_all` reads only its own live orders
(`crates/fbx-core/src/engine.rs:756-780`). Replay needs no timer logic and no outside state.

**The deadline, in the writer (overseer ruling, 2026-12-01).** The writer enforces each deadline
itself. The service (`crates/fbx-api/src/service.rs`), the one serialized step that owns the
`Writer`, keeps an in-memory, unjournaled deadline table: account -> (arm, deadline on the wall
clock, deadline on the monotonic clock, fired, cancelled). The API sends it an arm or a disarm
after the key store commits the change and before it answers. A strictly newer arm replaces the
entry; a disarm with a strictly newer number leaves a disarmed entry at that number, so a late
older arm cannot come back; older or equal numbers are ignored. At every writer step whose
reading is past an entry's deadline (the rule in "Clock"), the entry is fired: from then on the
account's places and modifies are refused 409 `held` before the engine, as the ledger-prefix
refusal is (`Refusal::Typed(Reason::Held)`; nothing is written), and at the first service step
(`Service::step`, every `TICK`) its cancel-all is sent through `Service::handle` as a client's
is, at most `LAPSES_PER_SECOND` in a `LAPSE_WINDOW`; one refused for a records outage or a seal
catch-up is sent again at a later step, any other refusal ends it. Cancels pass. A newer arm or a
disarm ends the hold. The only record is the ordinary `cancel_all`; replay needs nothing of the
timer.

**Invariant.** See "The protocol" below: the key store decides; no place or modify is accepted
at a writer step whose reading is past the deadline of the arm the writer holds, and an
authoritative lapse's resting orders are cancelled once the store takes the lapse, or at once when
it fails or is silent for `LOOKUP_BOUND` (later only while a records outage or the per-second
bound refuses the cancel-all). A lost arm message leaves the writer with the older, earlier
deadline: its fire is superseded by the row and the newer arm taken; a lost disarm likewise ends
in the store's disarm. Resending the same `op` sends the message again.

**Store.** Migration `V10__cancel_after.sql`: `cancel_after (account PK, arm, state, deadline,
timeout_ms, epoch, lapse, fence_position, cancel_position)`, `cancel_after_op` and
`cancel_after_event (account, lapse, arm, deadline, fence_position, cancel_position, how, key,
at)`. States: `armed`, `disarmed`, `lapsing`, `held`. Writes pass the key-store fence
(`keys.rs:513-529`) on the timer's own connection, not the mutexed key client (`keys.rs:369-373`).

**Request.** `POST /v1/orders/cancel-after {"timeout_ms": n, "expect": a, "op": {"id": "<32 hex>",
"at": <ms>}}`, or `{"resume": true, ...}`. Only `cancel_after` keys and the account's session
may call it. The option is off by default, only a `trade` key can
carry it, and it is a key-store column outside the journaled permissions that `matches_journal`
compares (`keys.rs:409-430`). To stop another key disarming a bot, do not give it the option.
The page and the API give it at create (`POST /v1/keys` with `cancel_after: true`) and take or
give it on an existing key (`PUT /v1/keys/{id}/cancel-after {"cancel_after": b}`, AAL2 session);
`GET /v1/keys` lists it. A production key takes it at create too (owner, 2026-12-01), so a bot's
key is never live without its timer: the production form (`operation_id`, `permissions`,
`ip_ranges`, `withdraw`) takes an optional `cancel_after`, stored with the key's creation request;
without trade it is 400 `permissions`; a repeat of the `operation_id` with another value is 409
`conflict`, as another permission or range is.
`CANCEL_AFTER_MIN` 5,000 ms, `CANCEL_AFTER_MAX` 600,000 ms (proposed). The row commits first.

| Case | Answer |
| --- | --- |
| `n` in range, `expect` = arm | 200 `{arm: a+1, state: "armed", deadline}`, once the writer has the arm |
| `n` = 0, `expect` = arm | 200 `{arm: a+1, state: "disarmed"}`; refused 409 `held` from `lapsing` or `held` |
| `resume`, state `held` | 200 `disarmed`, once the writer has it |
| a known `op`, same body | its first answer; another body 409 `op_conflict` |
| `expect` ≠ arm | 409 `arm_stale` with the row, or `timer_lapsed` with the lapse |
| no option, or a `read` key | 403 `scope` |
| wall time untrusted, at the request or under the row lock | 503 `clock` for an arm or a disarm |
| key store or writer down | 503; resend the same `op` |

The last 16 operations per account are kept (`TIMER_OPS_KEPT`, proposed), so a lost answer can
be re-read after a later change; `op` timing follows 7.2.

**What a client must know (review Q4).** A re-arm counts only once the key store **commits** it
before the deadline, judged by the store's own reading under the row lock, not when it was sent.
A change waits at most `TIMER_CHANGES_WAITING` (16) deep for the timers' one connection and is
answered within `LOOKUP_BOUND` (2.5 s); one not answered in that time is 503 and may still commit
or be refused afterwards: resend the same `op` to learn which. A re-arm that commits after the
deadline is refused 409 `timer_lapsed`: the timer lapses and the account's orders are cancelled;
arm again from `held` once they are. A bot therefore re-arms at least `LOOKUP_BOUND` plus its own
network time before the deadline (Kraken's guide says the same of its timer: call it every 15 to
30 s with a 60 s timeout).

**The protocol (overseer ruling after the #260 review of 462df640, 2026-12-02).** Four
builders patched one ordering at a time of {the service's fire, the cancel-all, a change's check,
the store commit, the store-to-service message, a crash}; each review found another. The timer
is therefore written here as one state machine for one account, checked exhaustively by a test
that drives the production decision functions (`crates/fbx-api/src/timer_protocol.rs`, below).

*Authority: the key store decides, and a fire is provisional until the store agrees.* The store
serializes every change and every lapse of an account under the row lock (`SELECT ... FOR
UPDATE`). The service only proposes: its fire holds the account at once, and its cancel-all waits
for the store's lapse, or for the store's silence (fail closed).

*Store row states*: `disarmed(n)`, `armed(n, D)`, `lapsing(m)` (the lapse of arm `n` is `m =
n + 1`), `held(m)`. *Service entry states* (per account, in memory): none; `waiting(n, D)`;
`fired(n)` (places refused, the store not yet answered); `owed(n)` (the store agreed, or failed or
was silent: the cancel-all is due); `cancelled(n)` (places refused until a newer arm or a
resume); `disarmed(n)`.

*Events*: a change request (arm, disarm or resume, with `expect` and the request's reading); the
service's check of it; its store commit or refusal; the store-to-service message delivered or
lost; a place or modify at a reading; a service step; the clock passing a deadline; the timer
task's lapse compare-and-set (taken, superseded, failed or timed out); the answer reaching the
service; a cancel-all journaled, or refused for a records outage; the look (item c); a crash and
restart; a takeover.

| Store row | Event (under the row lock) | Next |
| --- | --- | --- |
| `armed(n, D)` | arm or disarm with `expect` = `n`, reading `r` taken **after the lock is held**, trusted, `D` > `r`, the check not passed | `armed(n+1, r + t)` or `disarmed(n+1)` |
| `armed(n, D)` | the same with `D` ≤ `r`, or the service's check passed | unchanged; 409 `timer_lapsed` |
| any | arm or disarm whose request reading or locked reading is untrusted | unchanged; 503 `clock` |
| `disarmed(n)`, `held(n)` | arm with `expect` = `n` | `armed(n+1, r + t)` |
| `held(n)` | resume with `expect` = `n` | `disarmed(n+1)` |
| `lapsing(m)` | any change | unchanged; 409 `held` (`timer_lapsed` when `expect` < `m`) |
| any | `expect` ≠ the row's arm | unchanged; 409 `arm_stale` or `timer_lapsed` |
| `armed(n, D)` | lapse of `n` | `lapsing(n+1)`: **taken** |
| `lapsing(n+1)` | lapse of `n` | unchanged: taken (a repeat) |
| any other | lapse of `n` | unchanged: **superseded**, with the row |
| `lapsing(m)` | held mark of `m` with the cancel-all's position | `held(m)` |

| Service entry | Event (in the serialized step) | Next |
| --- | --- | --- |
| none or older | message of a committed arm `k` (any state, `k` strictly newer) | `waiting(k, D)` |
| none or older | message of a committed disarm or resume `k` | `disarmed(k)` |
| `waiting(n, D)` | a place, modify, check or step whose reading is due ("Clock") | `fired(n)`; places refused `held`; the task is told |
| `fired(n)` | answer taken | `owed(n)` |
| `fired(n)` | answer superseded with the row | the row as a start loads it: `armed` → `waiting` (due at once if passed), `disarmed` → `disarmed`, `lapsing` → `owed`, `held` → `cancelled`; places pass again unless that row holds |
| `fired(n)` | answer failed or timed out, or a step `LOOKUP_BOUND` after the fire with no answer | `owed(n)` (fail closed) |
| `owed(n)` | step with room in `LAPSES_PER_SECOND` and no records outage | cancel-all journaled; `cancelled(n)`; the task is told once archived |
| `owed(n)` | step in a records outage | unchanged; sent at a later step |
| `owed(n)`, `cancelled(n)` | answer superseded with the row | the row as a start loads it (a cancel-all already journaled stays: fail closed) |
| none, or any entry at `n` < `k` | the look finds `armed(k, D)` | `waiting(k, D)`, due at once if `D` passed or wall time is untrusted |
| any | crash or takeover | gone; the next writer loads every row: `armed` → `waiting` (due at once within `TIMER_RESTART_MARGIN`, untrusted, or after a region-loss recovery), `lapsing` → `owed`, `held` → `cancelled` |

(a) **The store decides a change at commit**, by its own reading taken after the row lock is
held, so no check before the lock can be stale. The service's check (`Service::timer_lapsed`, run
before the store) may refuse early; it is never what makes a change safe. A change that commits
has won: the client re-armed in time by the store's reading.

(b) **A fire is provisional.** When a service step finds an arm due, the account is held at once
and the timer task runs the lapse compare-and-set, bounded by `LOOKUP_BOUND`, and sends the
answer back to the service. Taken: the row is `lapsing` (durable) and the cancel-all is journaled
as soon as that answer reaches the service. Superseded by a committed newer arm or disarm: the service takes the row,
releases the hold and cancels nothing. Failed, timed out, or no answer `LOOKUP_BOUND` after the
fire: the cancel-all is journaled anyway, and the hold stays until a newer arm. The deliberate
safe-side cases: a place refused `held` during a fire the store then supersedes (one store call
long), and, when the store failed or was silent, a cancel-all of orders a re-arm committed in time
meant to keep. The `held` answer says so: "your orders are being cancelled unless the timer was
re-armed in time". The cost against the round-4 design: a lapse's cancel-all waits for one store
call (at most `LOOKUP_BOUND`); places are refused meanwhile, so only fills of resting orders can
happen in that call.

(b') **A fire is told as provisional** (round 9, F2). A change refused only because the
service's check found its arm passed, while the store's own reading under the lock has not
reached the deadline and no lapse is taken, is refused 503 `unavailable` ("the deadline passed
by the exchange's clock and the key store has not decided the lapse yet; send the same op
again"), never `timer_lapsed`: another change may still supersede the fire, so nothing may say
the orders are being cancelled. `timer_lapsed` is answered only when the store's row is lapsing
or held, or its own reading has passed the deadline.

(b'') **An adopted arm is never fired early** (round 9, F1). The service takes a store row while
it runs in two ways: the look, and a superseded lapse's answer. With the wall clock trusted it
uses the row's wall deadline, as before. With the wall clock untrusted it cannot judge the wall
deadline, and it does not fire the row at once (round 8 did, and so fired an arm the client had
just been told was armed): the entry's monotonic deadline is the reading plus the row's timeout,
which is at or after the true deadline because the row was committed at or before now. So such
an arm never fires early, and fires late by at most the time from its commit to its adoption
plus the row's timeout (round 10, G3). The time to adoption is not bounded while the store
answers no look: arm 1 for 600 s, arm 2 committed for 1 s with its message lost, the clock
untrusted and every look timing out, then arm 2 is adopted only when arm 1 fires (about 600 s)
and fires about 599 s after its true deadline. While the wall clock is untrusted no batch
seals (G4 below), so the late fire lets no resting order match before it; the first seal after
the clock is trusted again is the exposure. The arm's own message, whose deadlines are exact,
replaces such an entry while it has not fired.

The drift rule is not applied to any adopted entry, trusted clock included. It compares the
wall and monotonic clocks against the pair read when the arm was made, to catch a wall step
since then; an adopted entry has no such pair (its monotonic deadline is derived from the wall
deadline, or under an untrusted clock is a bound), so the comparison would measure the
service's own construction, not a step. Without it, an adopted entry still fires at its wall
deadline or its monotonic deadline, whichever comes first: a wall step forward fires it at
once, as the drift rule fires any entry on a step (fail closed); a wall step back can delay it
only to its monotonic deadline, at most the row's timeout after adoption, inside the bound
above. A start still loads every armed row due at once while the wall clock is
untrusted, and within `TIMER_RESTART_MARGIN` of its deadline (Leadership): that is the
restart's fail-closed rule, which the explorer exempts by name.

*While the wall clock is untrusted, do batches seal?* No: every scheduled time is skipped with
reason `clock` (`service.rs` `seal`: a reading in fault skips, `SkipReason::Clock`), so resting
orders do not match. Places and modifies are refused; cancels and cancel-alls are taken. The
step seals before it fires (`Service::step`: seal, then lapse), so the first seal after trust
returns can match a dead client's orders whose adopted deadline passed during the fault.
Proposed, not built: on the first step after a fault, run the fire check before the seal and
skip that one seal (`SkipReason::Clock`) if any entry is due.

*Does the store's lapse compare-and-set check the deadline?* No. The service fires on its two
clocks: the monotonic deadline, and the drift rule, both of which exist because the wall clock
can be wrong. A store that refused a lapse whose wall deadline had not passed by its own reading
would make the wall clock the only judge and undo them, exactly when the wall clock runs behind.
The store's authority is the order of changes and lapses on the row (rule a); the deadline of an
unchanged arm is the service's, and (b'') keeps the service from firing an arm early.

(c) **A crash at any point** leaves the row `armed` with its deadline passed (loaded due),
`lapsing` (loaded owed), `held`, or a newer arm the store committed in time. Nothing owed lives
only in memory: the service's `fired`/`owed` are rebuilt from the row.

(d) **The look.** Once per `TIMER_RETRY` of service steps the timer task reads the store's
`armed` rows and the service takes each one newer than its entry, or for an account it has no
entry for: the store committed that arm, so it superseded whatever the entry holds (a lost arm
after a disarm included, which the explorer found unenforced under the round-4 rule "an account
with an entry keeps it"). A committed arm whose message was lost, from a client that then died,
is enforced without a resend. The window of a lost arm is one look plus the lookup bound. A
store that stays down leaves such an arm unenforced until it answers (the explorer pins this
limit): the arm was never answered 200, and the client resends it; every fire the service made
is still cancelled (b).

*Invariant.* Call a lapse **authoritative** when the clock passes `D` while the row is `armed(n,
D)`; from then on (a) refuses every change over it. In every reachable state: if an authoritative
lapse has orders that rested through it, or a place taken since, and no cancel-all has been
journaled since, then (i) the row is `armed` past its deadline or `lapsing` (durable: a crash or a
takeover loads it due or owed), and (ii) when events stop (no new request, tick, loss, outage
start, store failure or crash; the outage ends; the process restarts if down), the cancel-all is
journaled. A fire the store supersedes is not authoritative; its cost is the safe-side case of (b).

*Exhaustive check* (`crates/fbx-api/tests/timer_protocol.rs`): a breadth-first search over every
interleaving of the events above for one account, with visited states hashed, no randomness,
asserting (i) at every state and (ii) from every state by the quiescent closure, and printing the
shortest counterexample of each kind. What runs is the production code for every decision
(`timer_protocol::commit`, `lapse`, `Entry` and its transitions, `Commit::message`); what is
modelled is the glue: the channels (in order; the change message may be lost), the timer task's
one record, the clock (whole seconds, one reading for wall and monotonic time), orders (resting
or not) and the journal (a cancel-all count). Build or buy (searched 2026-12-02): `stateright`
0.31 (MIT, BFS with "always" properties) fits, but brings dashmap, ahash, parking_lot, tiny_http
and rand 0.9 into a workspace whose `deny.toml` forbids duplicate versions; for one account the
search is a short loop over the production functions, so it is written in the test.

A restart can journal one redundant cancel-all (a fired entry whose record was not yet made). An
empty one still writes a `cancel_all` record with empty lists (`book.rs:1876-1891`), and changed
balances only (`book.rs:1093`). It cancels nothing and replays as recorded: harmless. Until format
3 journals an origin, the journal cannot tell a timer cancel from a client's; `cancel_after_event`
is the timer's audit.

**Clock.** The service's readings are the clock. Chrony slews the wall clock at up to 83,333 ppm,
and Linux applies the same frequency adjustment to `CLOCK_MONOTONIC`, which Rust's `Instant`
reads, so slewing cannot open a gap between them; only a step can. The pilot host
(`deploy/aws/chrony.host.conf`, `makestep 1.0 3`) steps only for an offset above 1 s during the
first three clock updates after chronyd starts, and the kernel steps the wall clock back 1 s at
an inserted leap second (chrony's default `leapsecmode system`). Either can trip the 1 s drift
rule and fire every armed timer at once (fail closed). Proposed, not built: `leapsecmode slew`
and serving only after chrony's first updates (sources: chrony.conf(5) `makestep`,
`maxslewrate`, `leapsecmode`; clock_gettime(2) `CLOCK_MONOTONIC`; Rust `std::time::Instant`). An entry fires when its monotonic deadline has
passed, or, while the wall clock is trusted, when its wall deadline has passed or the two clocks
have drifted apart by more than `TIMER_WITNESS_BOUND` (proposed 1,000 ms) since the arm, as after
a suspend or a step. While wall time is untrusted (`clock.rs:19-24`) arms and disarms are refused
(at the request and again under the row lock) and entries fire at their monotonic deadline; a
fault does not fire them. The API sends both deadlines from the one reading the store took under
the row lock, so both equal the store's.

**Leadership.** Only the process that holds the writer lease has a service, so a standby never
fires. At a start, before the run loop and so before any order is taken, every timer that is not
disarmed is read from the key store into the table, inside the lookup bound (`LOOKUP_BOUND`);
if the store cannot be read in it the start fails, it never serves, and a silent network ends
the start instead of holding it while the lease runs out, and the start gives the writer lease
back before it exits (review Q5), so a standby takes over at once rather than a lease later. An `armed` row whose wall deadline is at or before now plus
`TIMER_RESTART_MARGIN` (proposed 1,000 ms), every one while the wall clock is untrusted, and every
one after a `region_loss_recovery` (`http.rs`) is loaded fired; a `lapsing` row is loaded fired
and its cancel-all is sent again; a `held` row is loaded fired and cancelled. Key-store writes
are fenced by the generation and epoch the successor stores at start (`keys.rs`), so a deposed
process's changes and records fail; its cancel-alls need the journal lease. No request from before
a restart can be in flight after it.

**Standby (plan 1zg slice 2, #249).** A process started while another holds the lease waits as
a standby (`main.rs` `standby`) and has no `Writer`, no service and no timer task: the timer
task is spawned only in `App::start`, which takes a started `Writer`. It opens no key store
connection while it waits; the keys' and the timers' connections are opened after the take,
inside `TAKEOVER_CONNECT_BOUND` (`opened_after_the_take`), so a connection that dies during a
long wait cannot fail the timer load. After the take it loads every live timer before the run
loop, as a start does (above), so its first request already meets the table. The old writer's
owed cancel-all is neither lost nor sent twice: a deadline that passed while the old writer ran
and that the store recorded `held` is loaded fired and cancelled, not sent again; one the old
writer never fired (it died first, or the deadline passed during the wait or the take) is
loaded fired from its `armed` row and sent once; a `lapsing` row's is sent again. The one
redundant cancel-all above remains possible only when the old writer journaled it and died
before the store recorded it. Checks (`crates/fbx-api/tests/binary.rs`): a deadline that passes
after the take and before the new writer serves; one fired and recorded by the old writer
beside one that passed while the standby waited (each account refused `held` at its first
place, one `cancel_all` each, the new lapse recorded under the new epoch, the key store's
sessions ended during the wait); and a standby whose take is blocked past a due deadline
journals nothing and moves no row.

**Outage.** In a records outage every request, cancels included, is refused
(`crates/fbx-api/src/service.rs:1166-1168`) and seals are skipped (`001-api-and-accounts.md:483-487`).
A fired account's places are refused `held` (or for the outage); its cancel-all is sent at the
first step after the outage. Until the archive has that cancel-all, `GET`, the key list and the
page show the timer `lapsing`, not `held` (accepted by the overseer, 2026-12-01): the store says
`held` only for a cancel-all the archive has. Still able to fill: a batch sealed before the outage, and orders the
first seal after it takes, if it beats the cancel-all. A key-store outage changes nothing on the
safety path: the writer fires and cancels without it; only the display lags.

**Capacity.** No cap on armed accounts: one table entry and one row per account. Each service
step compares every entry's deadlines and sends at most `LAPSES_PER_SECOND` 32 (proposed) cancel-alls in a `LAPSE_WINDOW`, each with its own
seal check, so a due seal is never behind a burst. The timer task holds at most one record per
account and one store call. Detached arm and disarm changes (each runs on after its answer
times out, so the store commit and the writer's message are never cut in half) are capped at
`TIMER_CHANGES_WAITING` 16 waiting at once (a `tokio::sync::Semaphore`, the runtime's own
bounded-permit tool; overseer, 2026-12-01, Codex round 4 finding 4): with none free a change is
refused 503 `unavailable` at once, the table's "key store or writer down" row, and the client
resends the same `op`. The cancel lane (7.6) is built with X7, not X2 (overseer,
2026-11-30). A waiting lapse's account is already refused places, so only the cancel is late: by
at most `ceil(N / 32)` s for `N` accounts due together, 32 s for 1,000.

**Checks, red first** (real exchange, test clock): a stopped heartbeat gives one `cancel_all` and
a hold; a place past the API check when the deadline passes is refused `held` with no timer task
step; a deadline passes with the key store down: held and cancelled; an arm lost and a disarm lost
each fire at the older deadline; arms reaching the writer out of order keep the newest; a stale
record and a superseded lapse end in the task, and a later lapse is recorded; a restart with armed
timers and a slow store serves only after loading them; 1,000 armed accounts lapse with the live
task count bounded; a suspend and a wall step each fire armed timers; lease loss with timers armed
and `lapsing`, then succession, holds before any place and the old process journals nothing; a
standby takes over due, passed and recorded timers before any place and fires nothing while it
waits; a
key without the option cannot arm or disarm; a stale `expect` gets `arm_stale`; a burst of
`LAPSES_PER_SECOND` + 8 lapses keeps every seal on time and holds the waiting accounts; a
first arm committed in the store whose message is lost, never resent, still fires (and at once
when its deadline has passed); a re-arm checked before the deadline and held at the `timer_commit` stop point until the service
fired (and is held at `lapse_cancel`) is refused `timer_lapsed`, resending its `op` is refused,
and the old orders are cancelled once: with no restart, after a restart and after a takeover
(`tests/binary.rs`); the protocol explorer (`tests/timer_protocol.rs`); a disarm under an
untrusted clock is refused 503 `clock` for a clock behind and ahead; a start whose timer load
times out gives the lease back, so a standby takes over well inside a lease; the start's timer load is bounded by the
lookup bound; changes timed out on a stalled store leave at most
`TIMER_CHANGES_WAITING` tasks. The timer checks run on a manual clock half a seal interval past
a seal time, so no seal falls inside one: a run that crossed the top of the hour on the real
clock sealed a resting order mid-check (builder 5, 2026-12-01).

### 7.2 X3: mass cancel without a format change

**Amendment to spec 1 part 2, item 3** (`001-api-and-accounts.md:426-435`), replacing "A modify,
cancel or cancel-all has no such id yet" to the end of the `op` sentences: "A cancel-all may carry
`op`, an id and the client's timestamp. The key store holds it, not the journal, so it needs no
format change. A repeat whose first is answered returns the first answer and changes nothing.
Modifies and cancels still refuse `op` with 400 `body` until a record format carries it."

- `DELETE /v1/orders {"op": {"id", "at"}}`: an insert into `(account, id)`, unique as
  `api_key`'s operation id is (`migrations/V5__production_keys.sql`), marks it `pending` before
  submission, `done` with the answer after. A concurrent retry loses the insert: 409 `op_pending`.
- `done` repeated: the first answer; `pending` after a restart: 409 `op_unknown`, and the client
  reads open orders and history; another body: 409 `op_conflict`.
- `at` older than `OP_WINDOW` (86,400,000 ms, proposed) or ahead of the signing window is 400
  `op_expired`; rows are kept twice `OP_WINDOW`, so a deleted row is never taken for a new one.

### 7.3 X4: drop copy

- `GET /v1/events?gen=&seq=&n=&limit=`, any key of the account. Each entry is one of the
  account's records, whole, as history serves it (`001-api-and-accounts.md:436-450`), with its
  position `(gen, seq)` and `n`, the account's sequence on the active chain.
- **Cursor** `{gen, seq, n}`: the server checks the position is on the active chain, the check
  history already makes (`http.rs:6878-6898`); off it, 409 `off_chain` with `recovery`
  (`001-api-and-accounts.md:448`). A known position with another `n` is 409 `cursor`.
- **Rewind**: after `off_chain` the client drops entries from the branch point (they did not
  happen, `001-crypto-batch-demo.md:687-688`).
- **Deduplication** by position.
- **What waits**: entries up to the archive's acknowledged position, stopping before the first
  `outcome` whose `segment_confirmed` is not committed. Segments without an outcome get no
  confirmation (`specs/001c-record-format-2.md:39`), so non-fill entries never wait for one.
- **Order acknowledgements** stay on their own path: the write's answer after the archive
  acknowledges it (`001-api-and-accounts.md:420-425`). Drop copy is a second copy.
- **Latency**: non-fill entries p99 within 1 s of the answer; fills as rule 13's replies, p99
  under 1 s from the seal, all within 5 s (`001-crypto-batch-demo.md:383-385`). A 100 ms poller
  over 2,400 batches, an idle hour, an outage and a recovery fails on any breach.
- Retention: as the journal (7 years in production, `001-crypto-batch-demo.md:717`).

### 7.4 X1: environment segregation

- Each environment's `fbx-api` has its own key store and master key; the deploy check fails if
  two name the same database host or key file.
- The environment is in the key's text, not its id: ids stay 16 bytes, as the store
  (`V1__api_keys.sql`) and the journal (`crates/fbx-server/src/ledgers.rs:486-497`) hold them. The
  text gains a prefix (`c_`, `p_`, `l_`) and the signed message a seventh field, the environment;
  another environment's is 401 `environment` before lookup. Production takes only this form.
- Every answer carries `environment`; the adapter refuses another environment's answers.
- **Check, red first**: a certification key re-signed with production's generation and
  `production` is refused in production.

### 7.5 X6a: per-key request rate

The only pre-trade control that ships now: a per-key request rate, tighter than the account's 20
a second, set from an AAL2 session in the key store, refused 429 `key_rate`. It protects
requests as each key sends them; it is not a limit across an account's keys. A refusal writes no
record. Collars, order size and money limits wait for format 3 (section 8): a modify's resulting
size depends on the order, and a setting can tighten between the API's check and the writer.

### 7.6 X7: flood protection

**Envelope.** One buggy client, and small floods one host absorbs; not a distributed attack
(decision 5).

**Before the API.**

| Layer | Limit | Source |
| --- | --- | --- |
| Caddy 2.10.2, stock | `timeouts` read_header 5 s, read_body 10 s, write 30 s, idle 60 s; `max_header_size` 8 KiB; `request_body max_size` 64 KiB on `/v1`; `max_conns_per_host` 256 to the API | [options](https://caddyserver.com/docs/caddyfile/options); spike: `caddy adapt` takes each, exit 0 |
| HTTP/2 streams | no Caddyfile setting (spike: "unrecognized servers option"); Go's default "at least 100" per connection | [x/net/http2](https://pkg.go.dev/golang.org/x/net/http2#Server) |
| Host nftables | per address: over 64 connections to 443 dropped (`ct count`); over 20 new a second, burst 40, dropped; this bounds TLS handshakes | [Meters](https://wiki.nftables.org/wiki-nftables/index.php/Meters); spike: nftables 1.0.9 loads it, exit 0 |

Docker publishes `443:8443` (`deploy/aws/compose.cert.yaml:25-27`), so the rules sit in table
`inet fbx_flood` on prerouting at priority −150, after conntrack and before Docker's NAT,
installed by the pilot's Ansible (`ansible --check` shows drift).
With no load balancer, the packet's source is the client; Caddy passes it over loopback, the only
hop the API trusts (`main.rs:1120`; `http.rs:5229-5236`). **NAT**: clients sharing an address share
these limits; the per-account buckets separate them after sign-in.

**In the API.** Today: 100 signed requests a second per address unit before key lookup and 20 per
account (`http.rs:4741-4757`); one first-come queue of 1,024 (`lib.rs:61-62`; `http.rs:1989`) whose
senders wait while it is full (`http.rs:4713-4721`). Added:

- the per-address bucket for unsigned public reads; `Retry-After` on every 429;
- a **cancel lane** of 256 slots (proposed) for cancels, cancel-alls and lapses, served before
  the main lane and alternating when both wait;
- **fair scheduling**: at most `QUEUE_PER_ACCOUNT` 16 (proposed) waiting per account, round robin
  between accounts; over it, 429 `queue`;
- fail closed: a limiter or setting that cannot be read refuses the request.

Seals use their own database connections; pilot sign-up is by invite
(`deploy/compose.invites.yaml`), which bounds accounts.

**Load test, red first** (pinned seeds): connection churn, slow headers, handshake floods, 64
keys, one account at 10 times its limit, unsigned reads at 10 times the address limit, each layer
saturated in turn. A bystander placing one order a second keeps admission p99 under 250 ms and
unflooded fills; no seal is skipped; a 65th connection drops; a slow header is cut at 5 s; a cancel
under saturation is admitted within 1 s.

## 8. Depends on the record format 3 plan

These need records format 2 does not have; format 2 already gave control events to format 3
(`001c-record-format-2.md:280`). They are a separate tier A plan.

- **X5 account collars.** An order more than `collar_bp` from the reference the writer uses for
  the band in that step is refused. Open: which settings version a queued modify on a sealed
  order sees (format 2 already separates this for limits, `001c-record-format-2.md:402`).
- **X6 pre-trade limits.** Per account and key: `max_open`, open lots, `max_btc_held` (held plus
  open buys plus this order), checked by the writer as it takes the order. Open: who owns an order
  modified by another key; how key limits add up; legacy orders with no key; a limit lowered below
  current exposure; a change between seal and outcome.
- **Per-key largest order.** Needs the modified order's effective size at the writer.
- **X6b position and loss limits.** Needs a mark price and a reset rule.
- **Mass cancel by side, key or tag; journaled `op` and lapse origin.** A filtered cancel-all
  cancels a subset, which today's replay rejects, since it recomputes the whole set.

That plan must specify each new record's grammar; `format_upgrade` from formats 1 and 2, including
between a seal and its outcome; defaults for accounts and keys without settings; orders without
key ids; snapshot encoding; strict validators; vectors and oracles; and replay of formats 1, 2 and
3 across an upgrade with open and sealed orders and pending requests.

## 9. Slices, in three tracks

Gates merge first; checks fail before code. S 1-2 days, M 3-5, L over 2 weeks.

**Track 1: controls with no format change.**

| # | Slice | Gates | Tier, size |
| --- | --- | --- | --- |
| X1 | environment in answers, key prefix, signed environment, separate stores | none | A (signing), M |
| X2 | timer store, writer hold, task; the `cancel_after` key option at create and edit | X1 | A (writer path), M |
| X3 | `op` in the key store | X2 | B, S |
| X4 | drop copy | 1r slice A | B, S to M |
| X6a | per-key request rate | X1 | B, S |
| X7 | Caddy and nftables limits, public bucket, `Retry-After`, fair queue, cancel lane | X2 | B, M |
| E1, E2 | liquidity lists, refusals, disclosure, outside mid; 24 h share | X1 | B, M; S |

**Track 2: client and bot.**

| # | Slice | Gates | Tier, size |
| --- | --- | --- | --- |
| C0 to C2 | plan; trading core with sandbox; async and registration | X1, #246 | B, S to M each |
| C3 | market data | 1r B and C (public routes) | B, M |
| C4 | bot | C1, X2, E1, #254, 1r A | B, M |
| C5 | stop and dead-man drill, image, egress | C4, #255 | B, S to M |
| C6 | guide for track 1, run by `pytest-markdown-docs` | C1, track 1 | B, S |
| C7 | soak | C5 | B, M |
| C8 | pilot run on the home server | C7, X2 and E1 **deployed** | B, S |
| C9, C10 | Freqtrade spike and upstream PR; Hummingbot spike | C2, C3 | B, S to L |

The bot runs nowhere before X2 is deployed (owner).

**Track 3: format 3 controls** (X5, X6, X6b, filtered mass cancel): the separate plan (section 8).

## 10. Bot checks (each fails before its code, with a planted counterexample)

Against a real local exchange (`deploy/compose.yaml`) and seeded fake Coinbase and Kraken books;
no mock.

| Property | Input | Planted failure that must go red |
| --- | --- | --- |
| Price effect | a tester walks the price down 9% | rule 3 off, still quoting past 1% |
| One commitment | the mid jumps inside a batch | a bot that cancels mid-batch |
| Stop | resting and sealed quotes; a dropped place answer | revoke before cancel |
| Dead-man | the container killed, then the home line cut | no `cancel_all` within 30 s plus one tick and one outcome |
| Soak (C7) | 2,400 batches at 500 ms | under 95% of marketable orders filled within 2 batches |

## 11. Hosting: a home server (owner, 2026-11-30)

The owner chose a home DL380 on his condition: "cancel-after timer must protect from orders
resting on exchange." So X2 is a hard gate.

- **Cost**: no new bill (a t4g.nano was ≈ $7.36 a month: [EC2](https://aws.amazon.com/ec2/pricing/on-demand/) $3.07, EBS $0.64, [IPv4](https://aws.amazon.com/vpc/pricing/) $3.65).
- **Risks accepted**: power, home line and CI reboots stop it; CI secrets share the box.
- **Clock**: chrony checked each minute (signing allows 5 s, `lib.rs:74`); out of bounds, it stops.

The key goes once over SSH into a root-only 0600 file, mounted read-only, outside the CI runner's
account.

## 12. Owner decisions (2026-11-30)

1. Policy (section 5) and limits (6.3): **approved**; safety stops may cancel at once.
2. Host: **a home DL380**, with X2 as a hard gate.
3. Disclosure with the outside price shown: **agreed** (E1, E2).
4. CI access: **agreed**, a read-only deploy key as fbx-custody uses (fbx-custody
   `.github/workflows/ci.yml:90`). The owner runs `ssh-keygen -t ed25519 -N "" -C fbx-ccxt-ci -f
   fbx-ccxt-ci`, adds the `.pub` to fbx-exchange's deploy keys (write off), adds the private file
   as fbx-ccxt's secret `FBX_EXCHANGE_DEPLOY_KEY`, and deletes both files.
5. **No upstream flood service during certification.** Before real money: Cloudflare Free or Pro
   ([plans](https://www.cloudflare.com/plans/network-cdn/)) or AWS WAF
   ([pricing](https://aws.amazon.com/waf/pricing/)).

## 13. Risks

Thin-market price impact; home outages; lapses wait through records outages; spurious lapses on
restart; collars and money limits wait for format 3; volumetric attacks are out of scope.

## Codex review round 1 and rulings

`plan-1zl-codex1.txt`: eight findings, all accepted: price policy, limits and stopping, gates,
no book, funding, delivery, checks, hosting.

## Codex review round 2 and rulings

`plan-1zl-codex2.txt`: eight findings, all accepted: account timer, honest outages, settings in
the writer, drop-copy sequence, environments, safety stops, tiers.

## Codex review round 3 and rulings

`plan-1zl-codex3.txt`, eight findings, all accepted: timer work bounded and out of the writer's step; arms in
the key store; clock rule; format 3 as its own plan; drop-copy cursor and latency; settings
questions to format 3; flood envelope and limits before the API; `expect` and `op` (7.1 to 7.6, 8).

## Codex review round 4 and rulings

`plan-1zl-codex4.txt`, the last round; six findings, all accepted under the overseer's rulings.

1. In-flight places escape (P1): the writer's cancel-all-and-hold refuses before the engine, no record (7.1).
2. Lapse recovery and origin (P1): fence position, adopt or submit, event table as the audit (7.1).
3. Clock and leadership (P1): wall authority, monotonic witness, lease-only task, restart rule (7.1).
4. Arming authority and cap (P2): a `cancel_after` key option; no account cap; lapse delay bound (7.1).
5. Operation ids (P2): `op` timestamp, window and retention; 16 kept per account (7.1, 7.2).
6. X6a (P2): per-key request rate only; order size to format 3 (7.5, 8).

## X2 build review, Codex round 1 and rulings

`x2-codex1.txt` (design-review directory), four findings, all accepted: a key-store outage at the
deadline left the account unheld and its orders resting (now held and cancelled at the due arm);
an arm committed after its answer timed out was never watched (the change runs in its own task);
a lapse whose commit answer was lost was dropped on retry (taken up); a place between the lapse's
commit and its `Hold` (the hold now comes first).

## X2 build review, Codex round 2 and rulings

`x2-codex2.txt`, five findings, all accepted. One stalled key-store call held up every other lapse:
each lapse now runs in its own task, its compare-and-set bounded by the lookup bound, and each
due account is held first. The emergency cancel is sent again every `TIMER_RETRY` until it is
taken, refused `held`, or the writer stops. The writer remembers the newest arm each release
named and ignores an older hold or cancel-all-and-hold, so a late emergency cancel cannot lock an
account a change has freed. Every committed change that leaves the timer unheld releases the
writer's hold with its arm, inside the change's own task, so a disarm after a failed lapse and a
resume whose answer timed out both free the account.

## X2 build review, Codex round 3 and the overseer's ruling

`x2-codex3.txt`, five findings, all races between the asynchronous timer task, the key store and
the writer's hold: a place already queued at the deadline was taken before the `Hold`; stale lapse
work after a re-arm; stale cancel submissions retried forever and could starve current lapses;
`mark_held` tasks unbounded under a store stall; a delayed old change notification replaced the
current watch. Ruling (2026-12-01): the writer enforces the deadline itself (7.1, "The deadline,
in the writer"). Each finding has no place left to happen: the place is checked against the
deadline in the writer's own step; the task only records, one record per account, one call at a
time, and a superseded record ends; arm messages are ordered by arm number in the writer. Removed:
the writer's `Hold`/`Release`/`CancelAllHold` requests and their watermark, the emergency cancel
and its resends, the per-lapse tasks, the lapse adoption scan at restart, and `TIMER_POLL`.

## X2 build review, Codex round 4 (final) and answers

`x2-codex4.txt`, four findings. Fixed: a re-arm reaching the writer between a fired deadline and
its cancel-all dropped the cancel-all (the entry now carries the owed cancel-all and stays held
until it is journaled). Answered: a first arm the writer does not have yet is not promised (the
200 comes only once the writer has it; a resent `op` sends it again); the note channel holds at
most the notes of one store call, bounded by `LOOKUP_BOUND`; detached change tasks wait on a
connection whose statements, locks and transactions end within `SESSION_BOUND` (`main.rs`
`database_limits`), behind the per-address and per-account request rates.
