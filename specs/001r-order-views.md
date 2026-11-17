# Spec 1r: order views

Status: draft, after Codex review round 1. It adds read views over records the journal already
holds. No new record kind, no new field, no change to replay or to any snapshot encoding.

## Why

Rahul tried the certification host's REST API on 2026-11-17 and could not do three things:

1. "I enter an order, I can't see it's in flight."
2. "After the seal, I can't tell what state it is in."
3. Historical orders: "time entered, feedcode, market, price, volume, status, fills, fill
   prices".

Binance Spot answers these with `GET /api/v3/order`, `GET /api/v3/allOrders`,
`GET /api/v3/myTrades` and `GET /api/v3/time`. This spec gives FBX the same answers, shaped by
what a batch auction is: an order can be sealed and still unfilled, and a cancel can be queued
and still fail.

## What exists today

Measured on `https://cert.fbatchex.com` on 2026-11-17, and read from the routes in
`crates/fbx-api/src/http.rs` on main (8d4be44e):

- **Built:** `GET /v1/markets` (market, tick, lot, seal interval, taker fee, maximum lots);
  `GET /v1/balance`; `GET /v1/orders/open`; `GET /v1/history` (the account's raw journal lines);
  place, modify, cancel and cancel-all; the faucet; `GET /v1/session`; deposits and withdrawals
  (spec 1o); `GET /v1/backup-position`; `POST /v1/keys/{id}/confirm`.
- **Partly visible already:** `GET /v1/orders/open` shows each open order's priority `batch`,
  `seq`, `fee_reserved` and its `queued` requests. It does not show whether the order is sealed,
  and it forgets an order once it closes.
- **Specified, not built:** `GET /v1/chain`, `GET /v1/batches/{gen}/{seq}` and
  `GET /v1/trades` (spec 1 part 2, "Endpoints"); `POST /v1/keys`, `GET /v1/keys` and
  `DELETE /v1/keys/{id}`, which spec 1 part 2 marks "this part builds".
- **Missing:** a single-order read (`GET /v1/orders/1` is 405), an order history, a fill list,
  a server time, and any view of the seal schedule or its faults.

## 1. The order model

An order has two separate states and a list of requests. One status field cannot carry all
three, so the API shows them apart. FIX and ccxt are mapped from them (section 7).

### Lifecycle

| `status` | When | Record that sets it |
| --- | --- | --- |
| `open` | accepted, some size left, not ended | `order_accepted`, or `order_replaced` for the new order |
| `filled` | no size left after a fill | the `fill` that takes `remaining_lots` to 0 |
| `cancelled` | a cancel took effect | `order_cancelled`, or the immediate `cancel_all` whose `cancelled` array names it |
| `expired` | an IOC order after its batch's outcome | `order_expired` |
| `replaced` | a modify changed its price or raised its size | the `order_replaced` whose `order` names it |
| `rejected` | a placement the writer refused | `order_rejected` |

- **Fills and an end can both happen.** An IOC order can fill part of its size and then expire.
  A good-till-cancelled order can fill part, rest, and be cancelled later. The order keeps its
  fills; `status` names how it ended.
- **No-trade and hold leave orders open.** After either, a good-till-cancelled order stays
  `open` and takes part in the next seal. An IOC order expires after any outcome (spec 1
  rule 4).
- **A fee release is not an end.** `fee_released` gives back an unfilled buy's fee reserve after
  its batch; the order can stay `open` (spec 1 rule 7).
- **Self-trade is a rejection.** The later of two crossing orders of one account is refused
  `self_trade` (spec 1 rule 6): a `rejected` placement, or a refused modify. There is no
  self-trade fill and no self-trade expiry.

### Batch phase

`phase` is set only while `status` is `open`:

- `unsealed`: the order takes part in the next seal. `seals_at` is the market's `next_at`
  (section 3), an estimate, not a promise.
- `sealed`: the order is in batch `batch` (that batch's `seal` position), from the seal until
  that batch's `outcome` record. It can still fill. A cancel or modify against it is queued
  (spec 1 rule 4).

An open order is `sealed` exactly when the newest `seal` of its book at or before the answer's
as-of position (section 2) comes after the order's entry record and has no `outcome` at or
before that position. `priority_batch` and `seq` stay as `GET /v1/orders/open` shows them
(spec 1 rule 8).

### Requests

`requests` lists every modify and cancel the writer took against the order, in writer order.
Several requests on one order apply in that order, each seeing the result of the one before
(spec 1 rule 4).

| `state` | Meaning | Records |
| --- | --- | --- |
| `applied` | it took effect | `order_modified`, `order_replaced` or `order_cancelled`, with `queued_at` `null` when immediate or naming the queuing record; or the immediate `cancel_all` |
| `queued` | the order was sealed; it waits for the outcome | `request_queued`, or the `cancel_all` whose `queued` array names the order |
| `refused` | the writer refused it, with `reason` | `request_refused`, `queued_at` `null` when immediate |

- **A queued cancel is not yet a cancellation.** The outcome can fill the order first; the
  cancel then ends `refused` `already_filled`.
- **A queued modify can be refused after the outcome:** `changed_by_fill` if the outcome
  changed the remaining size, or `funds`, `self_trade`, `collar`, `no_reference`, `too_large`,
  `zero_size`. The order stays **as the outcome left it**.
- **A request against an order already ended** is refused with the writer's name for why:
  `already_filled`, `already_expired`, or `already_cancelled` (a cancelled or a replaced order).
  It is listed on that order.
- **A request for an id that is not the caller's order** (unknown, or another account's) is
  refused `unknown_order`. It belongs to no order view; it shows only in `GET /v1/history`.
- **Cancel-all.** Its immediate cancels are `applied` at the `cancel_all` record. Its queued
  cancels are `queued` at that record, and end as the `order_cancelled` or `request_refused`
  whose `queued_at` names it.

**Request terms.** Each request shows `kind` (`modify` or `cancel`), `position` (the record that
took it), `state`, `reason`, `queued_at`, `resolved_position`, and for a modify `terms`:
`{price, lots, expected}`.

| Modify path | `price` | `lots` | `expected` |
| --- | --- | --- | --- |
| queued, or refused at once or later | from `request_queued` or `request_refused` | from the record | from the record |
| applied at once as a size cut (`order_modified`) | the order's price (a size cut leaves it) | `order_modified.lots` | `null`: not journaled for an immediate modify |
| applied at once as a replacement (`order_replaced`) | `order_replaced.price` | `order_replaced.lots` | `null`: not journaled for an immediate modify |

The answer carries `terms_missing: ["expected"]` with that reason wherever it is `null`.

### Replacement chains

- Lowering the size keeps the order's `id` (`order_modified`).
- Changing the price or raising the size ends the order as `replaced` and makes a new order
  whose `id` is the `order_replaced` record's own sequence number (record format 1, section 4).
- The old order shows `replaced_by`; the new one shows `replaces`. Both keep the first order's
  `client_id`, `side` and `tif`. Each order keeps its own `price` and entry time.
- `GET /v1/orders?client_id=` lists the chain's orders in entry order, paged like any list
  (section 3). The live order, if any, is the one whose `status` is not `replaced`.

### Rejected placements

A rejected placement never became an order. It is listed with `id` `null` and `rejection`, the
position of its `order_rejected` record, which is its only identity. It shows `client_id`,
`side`, `price`, `lots`, `tif` and `reason` from that record, and `entered_at` its `time`. Its
quantities are 0, `avg_price` `null`, and `phase`, `requests` and `fills` are absent. A place
repeated with the same `client_id` answers that rejection again (spec 1 rule 2).

### Quantities

Prices are integer ticks of 0.01 USDT and sizes integer lots, as the API already uses. One tick
times one lot is one micro-USDT, so quote amounts are exact. Sums use 128-bit integers.

| Field | Meaning | Source |
| --- | --- | --- |
| `lots` | the size at entry | `order_accepted.lots`, or `order_replaced.lots` |
| `cut_lots` | lots removed by size cuts | at each `order_modified`: the remaining size before it, less its `lots` (its new remaining size) |
| `filled_lots` | lots filled | the sum of the order's `fill.lots` |
| `remaining_lots` | size not filled: still open, or left when the order ended | `lots − cut_lots − filled_lots` |
| `filled_quote` | micro-USDT filled, a decimal string | the sum of `fill.price × fill.lots` |
| `avg_price` | `filled_quote ÷ filled_lots` in ticks, a decimal string with 4 places, rounded to nearest, ties to even; `null` with no fill | the fills |
| `fees_paid` | micro-USDT, a decimal string | the sum of the order's `fill.fee` |
| `fee_reserved` | micro-USDT the order holds for its fee, a decimal string | an aggressive buy holds the fee of its joining batch's `rule_version` from entry until its batch's outcome, an immediate cancel, or a replacement; otherwise `"0"` |
| `fee_released` | micro-USDT outcomes gave back, a decimal string | the sum of the order's `fee_released.released` |

**Invariant:** `lots = filled_lots + cut_lots + remaining_lots`, always. An immediate cancel's fee
release is inside its balance block, which names no order (record format 1, "Fee releases"), so
`fee_released` counts outcome releases only.

### Liquidity

A fill is `aggressive` when it is in the order's **joining batch** and `passive` otherwise
(spec 1 rule 7). The joining batch is the batch of the first `seal` of the order's book after
its entry record, on the active chain. So:

- an order entered before the first seal ever joins the first batch;
- an order entered while batch N awaits its outcome joins N+1, since N's seal came before it;
- a replacement applied after N's outcome is a new order and joins the next batch;
- a size cut keeps the entry record, so it keeps the joining batch;
- a skipped seal writes no `seal` record and moves nothing.

## 2. Where each field comes from

Every view is a **projection**: a fold over the active chain's records in journal order, by the
rules of section 1. It never reads the writer's live state.

- **The as-of position.** An answer is computed as of one position, the archive-acknowledged
  head when the first request of a traversal arrived. That position is its `watermark`. No
  answer shows a record after it, and the bucket holds every record before it.
- **The account's own records** give almost everything: `order_accepted`, `order_rejected`,
  `order_modified`, `order_replaced`, `order_cancelled`, `order_expired`, `cancel_all`,
  `request_queued`, `request_refused`, `fill` and `fee_released`.
- **Records with no account** give three things, never their other content:
  - **A fill's batch and execution time.** A `fill` does not name its batch. An outcome
    transaction is its `outcome` record, then its fills by order id (record format 1,
    "Records 4's order"). So a fill's outcome is the `outcome` record of the same book that
    directly precedes the run of fills it is in, on the active chain. Any other record there is
    a broken journal, and the projection stops with 503 `unavailable`. The outcome gives
    `batch` (`batch_gen`, `batch_seq`) and the execution time (its `time`, spec 1 rule 13).
  - **Phase and liquidity** need the book's `seal` and `outcome` positions.
  - **The market's seal state** (section 3) needs `seal`, `seal_skipped` and `outcome`.
- **Rule versions** give the fee for `fee_reserved`: a `seal`'s `rule_version`, and the fee
  that version sets (spec 1 rule 7).
- **Time entered** is the entry record's `time` (spec 1 Records 2). **Market** is the book as
  `GET /v1/markets` shows it (`BTC/USDT`), what Rahul calls the feed code.
- **Built from the whole chain.** The projection is rebuilt from the active chain's records when
  the server starts. A restart, a snapshot restore and a recovery give the same views, since the
  records are the same.

No field needs new data, with one gap: an immediate modify's `expected` (section 1). Decision 1
asks Rahul whether to journal it.

### Account scoping

Every view is scoped to the caller's account **before** any filter, count, page or embedded
list is computed.

- A single-order read of an id that is not the caller's accepted order is 404 `not_found`,
  the same whether it is unknown or another account's.
- An `order=` filter on fills naming such an id is 404 `not_found` the same way. A `client_id=`
  filter matches only the caller's orders.
- Counts, embedded fills and embedded requests come from the caller's records only.
- Cursor positions are journal positions, which the public chain already shows. An answer
  depends only on the caller's records, so a cursor reveals nothing.
- The stream (section 5) carries only the caller's records and views derived from them, never
  an `outcome`'s curves or another account's fill.

## 3. Slice A: pilot-blocking

### `GET /v1/orders/{id}`

Who: `read`. One order, every field of section 1: `id`, `client_id`, `market`, `side`, `price`,
`lots`, `tif`, `entered_at`, `entered_position`, `status`, `phase` (with `seals_at` or `batch`),
`priority_batch`, `seq`, the quantities, `replaces`, `replaced_by`, `ended` (`null`, or
`{position, time, by}`, `by` one of `fill`, `cancel`, `cancel_all`, `expiry`, `replace`),
`requests`, `fills` (as `GET /v1/fills` shows them), `updated_at` and `updated_position` (the
newest record about the order). As of the acknowledged head.

### Lists: `GET /v1/orders` and `GET /v1/fills`

Who: `read`. Orders oldest first by entry position, rejected placements in their place. Fills
oldest first by fill position.

| Query field | Orders | Fills |
| --- | --- | --- |
| `status` | `open`, `closed` (every status but `open`) or `all` (default) | |
| `client_id` | the chain of section 1 | |
| `order` | | one of the caller's orders |
| `start`, `end` | on `entered_at`; `start` inclusive, `end` exclusive; times as the journal writes them | on `time` |
| `limit` | 1 to 1,000, default 500 | likewise |
| `cursor` | from `next`; absent on a first page | likewise |

Any other field, or a value outside its grammar, is 400 `body` or `range`.

- **One traversal, one as-of position.** The first page fixes its as-of position. `next` is
  `{as_of: {gen, seq}, after: {gen, seq}}`: the as-of position and the last entry's position.
  Every later page answers as of that same position, with the same filters. So an entry's
  membership and status cannot change during a traversal, and pages never repeat or skip one.
  A new traversal sees later changes. A last page has `next` `null`.
- Each order entry is as `GET /v1/orders/{id}`, without `fills` and `requests`, plus
  `fill_count` and `request_count`.
- Each fill: `id` (the `fill` record's position; a buy's is its trade report's transaction id,
  spec 1 rule 13), `order`, `market`, `side`, `batch`, `outcome` (position), `price`, `lots`,
  `quote` (`price × lots` micro-USDT), `fee`, `liquidity`, and `time`: the execution time, the
  outcome's `time`. It is not the trade report's later publication time (spec 1 rule 13).
- A fill is one order's result in one outcome, with the exchange as counterparty (spec 1
  rule 7), not a pair of matched orders.

### Identity, recovery and the off-chain answer

- **Identity is a position.** An order id is a sequence number, and a recovery can reuse a
  sequence number in the new generation for another record. So a client keeps orders by
  `entered_position` (or `rejection`) and fills by `id`, each a `{gen, seq}`, never by number
  alone.
- **Off the chain.** A request whose `cursor` names a position a region-loss recovery orphaned
  is 409 `off_chain` with `recovery` (the recovery record's position) and `parent` (the
  position it continues from).
- **What the client does.** It drops every entry it holds whose position is off the active chain.
  It starts a new traversal from its newest **checkpoint** at or before `parent`: a position it
  read at or before `GET /v1/backup-position`'s, which no recovery can roll back (spec 1
  rule 15, "Reconciling"). It drops entries it already holds by position. Nothing between the
  checkpoint and the parent is skipped, and nothing is counted twice.
- A client keeps each reply until the backup position passes its watermark, and rechecks the
  active chain on reconnect, on an error and on a new generation (spec 1 rule 15).

### `GET /v1/time`

Who: anyone. `{time, clock}`: `time` is the server's synchronised clock now, as the journal
writes times; `clock` is `{synced, error_ns}` from the last chrony reading (spec 1 Records 7).
It reflects no record and waits for nothing.

### Seal state in `GET /v1/markets`

`GET /v1/markets` gains `seal`. Its record fields are as of the watermark `GET /v1/markets`
already carries, the last acknowledged position. `state` is live service state, not a record.

| Field | Meaning |
| --- | --- |
| `state` | `scheduled`; `awaiting_outcome` (`batch` is sealed, its outcome not yet acknowledged); or `paused` with `reason` `clock` (a clock fault), `records` (a records outage), `resuming` (the writer is journaling missed times) or `stopped` |
| `next_at` | the next scheduled seal on the interval's grid (spec 1 rule 1), **an estimate**: the writer seals then only if nothing is paused and the previous batch's outcome and queued requests are done |
| `after_outcome_of` | while a batch awaits its outcome, that batch (spec 1 rule 4) |
| `last_seal` | `{batch, scheduled, time}` from the newest `seal` |
| `last_outcome` | `{batch, position, result, time}` from the newest `outcome` |
| `skipped` | the `seal_skipped` records since the newest seal, newest first, at most 100, each `{position, scheduled, reason}`; reserves stay held through them (spec 1 rule 4) |

### Lost answers: what to resend and what to read

| Call | Resend? | What happens | Read instead |
| --- | --- | --- | --- |
| `POST /v1/orders` | yes, same `client_id` | the repeat answers the first request and changes nothing (spec 1 rule 2) | `GET /v1/orders?client_id=` |
| `DELETE /v1/orders/{id}`, order unsealed | harmless | if the first applied, the second is refused `already_cancelled` at once | the order's `requests` |
| `DELETE /v1/orders/{id}`, order sealed | harmless to the order | the second is **queued** too. After the outcome the first applies (or is refused `already_filled`), and the second is refused `already_cancelled` (or `already_filled`). The order's `requests` shows both | the order's `requests` |
| `PATCH /v1/orders/{id}` | **no** (spec 1 part 2, Endpoints item 3) | a second modify can apply to the result of the first | the order's `requests` and `replaced_by` |
| `DELETE /v1/orders` | **no** | a second call cancels orders placed after the first | `GET /v1/orders?status=open` and each order's `requests` |
| any read | yes | | |

**What a tester can and cannot reconcile today.** A tester can always learn an order's current
state, every change to it and when it happened. A tester whose modify answer was lost sees any
`order_modified` or `order_replaced` after the time it sent the modify, with its new price and
lots. It cannot prove that change was its own request: an immediate modify journals no
`expected` and no request id. With one modify in flight per order, the change is its own. A write
answered 503 `records_unavailable_pending` has no result; the tester reads the order after the
outage.

## 4. Slice B: public results and the rules

- Build the public views spec 1 part 2 already specifies: `GET /v1/chain`,
  `GET /v1/batches/{gen}/{seq}` and `GET /v1/trades`. Add `GET /v1/batches?cursor=&limit=`
  listing outcomes oldest first, paged as in section 3.
- **These are historical, not live depth.** A batch's `curves` are that sealed batch's aggregate
  demand and supply (spec 1 rule 13). Later orders, cancels and fills change the book, so they
  are not the current book. The answer names them `historical_curves` and says which batch. No
  price, volume or order of the open batch is computed for publication (spec 1 rule 13).
- **The rules in one call.** `GET /v1/markets` already gives tick, lot, seal interval, taker fee
  and maximum lots. It gains only what is missing: `tifs` (`gtc`, `ioc`), the request limits in
  force (requests per second, and the key-management and withdrawal limits of spec 1k B6), and
  `rejects`, every reject name with one line on its meaning.
- **Working examples.** `crates/fbx-api/README.md` gains one signed read, one signed place for a
  trade key, and one answer for each error class (400, 401, 403, 404, 409, 429, 503). A test
  sends each to a real server and compares the whole answer with the README's.

## 5. Slice C: push, market data, reference, test order

In this order.

### User stream: `GET /v1/stream`

Server-Sent Events (section 7). One event per record of the caller's account.

- **The event.** Its `id` is the record's position, `gen:seq`. Its data is the record's `kind`
  and **every view of the caller's it changed**: each order (as `GET /v1/orders/{id}`, without
  nested lists) and each fill. A `cancel_all` is one event carrying every order it cancelled or
  queued a cancel for. An outcome transaction gives one event per record of the caller's in it
  (each fill, release, expiry, balance and queued request). Views are as of that record.
- **Auth.** A key client signs the `GET` as any read; each reconnect is a new signed request
  with a fresh nonce. A browser uses its AAL2 session cookie, which an `EventSource` sends, so
  the page needs no new scheme. A revoked key or an ended session closes the stream at once.
- **Where it starts.** The resume position is the `Last-Event-ID` header, or `after` (a signed
  query field, `gen:seq`); both present and different is 400 `body`. With neither, the stream
  starts at the acknowledged head and sends only later records.
- **Replay, then live, with no gap.** The server takes the acknowledged head H at connect, sends
  every record of the caller's after the resume position through H from the journal, then every
  later record as the archive acknowledges it. Each record is sent once per connection, in
  journal order. Across reconnects delivery is at least once: a client drops an event whose
  position it already has.
- **A bad position.** One outside the grammar is 400 before the stream opens. One a recovery
  orphaned gets a single `off_chain` event with `recovery` and `parent`, and the stream closes;
  the client resumes from its checkpoint (section 3).
- **Limits.** At most a fixed number of open streams per account (an `fbx-budget` setting,
  chosen at the slice); more is 429 `rate`.

### Candles and ticker

`GET /v1/candles?interval=` (1 minute, 1 hour, 1 day) and `GET /v1/ticker`, from `outcome`
records only: open, high, low and close of the clear prices in the interval, and the sum of their
volumes. An interval with no clear has no candle. The ticker is the last clear and the 24 hours
of outcomes before now.

### The reference

An OpenAPI 3.1 document generated from the routes (section 7), at `GET /v1/openapi.json`, with
each route's auth, request and response schemas, error codes and one example. A stock renderer
shows it on the certification host. Generation alone does not stop drift: handler annotations
can be wrong. So a contract test, for every route:

- checks the server serves exactly the documented routes and methods;
- sends the documented example and validates the real answer against the documented response
  schema (JSON Schema 2020-12, which OpenAPI 3.1 uses);
- sends it with no auth, and with a read key on a trade route, and checks the documented 401 and
  403;
- sends one bad body and checks the documented 400.

### Test order, last

`POST /v1/orders/test` runs a place's checks against the state as of the acknowledged head and
writes no record. A pass does not promise acceptance: funds, the reference, the book and the batch
can change before a real place. It reserves nothing, and it counts against the place rate limit.

## 6. Out of scope

Order lists (OCO, OTO), stop and trailing orders, smart order routing, margin, and an indicative
price before the seal (spec 1 rule 13).

## 7. Build or buy

| Need | Existing standard or tool | Choice |
| --- | --- | --- |
| Order and trade shapes | ccxt's unified Order and Trade structures ([ccxt Manual](https://github.com/ccxt/ccxt/blob/master/wiki/Manual.md), "Order Structure", "Trade Structure", at ccxt `cc0344b8`) | a **mapping target**, not FBX's native names; `fbx-ccxt` maps to it. Its one `status` cannot carry `sealed` or a queued request |
| Status vocabulary | FIX 4.4 `OrdStatus` (39) and `ExecType` (150) ([FIXopaedia tag 39](https://www.b2bits.com/fixopaedia/fixdic44/tag_39_OrdStatus_.html), [tag 150](https://www.b2bits.com/fixopaedia/fixdic44/tag_150_ExecType_.html)) | a **mapping target**; no FIX session is built |
| Push with resume | Server-Sent Events ([WHATWG HTML, "Server-sent events"](https://html.spec.whatwg.org/multipage/server-sent-events.html)) | use it: event ids and `Last-Event-ID` reconnection are in the standard and run over the API's HTTPS. The standard gives syntax only; replay, the live handoff, archive gating and cursor checks are ours (section 5) |
| API reference | OpenAPI 3.1 ([3.1.0](https://spec.openapis.org/oas/v3.1.0)); `utoipa` 6.0.0 and `utoipa-axum` 0.3.0 generate it from axum routes ([utoipa](https://docs.rs/utoipa/6.0.0/utoipa/), [utoipa-axum](https://docs.rs/utoipa-axum/0.3.0/utoipa_axum/)); `aide` 0.15.1 the alternative | `utoipa` with `utoipa-axum`. Their fit with this checkout's axum and Rust is the slice's spike |
| Schema check in the contract test | the `jsonschema` crate, 0.61.2 on crates.io (2026-11-12), a JSON Schema 2020-12 validator | use it; pin at the spike |
| Rendering | Redoc CE, MIT ([Redocly/redoc](https://github.com/Redocly/redoc), [Redoc CE docs](https://redocly.com/docs/redoc)) | its standalone HTML, pinned. The spike renders our document and records what it does not show |

### Status mapping

| FBX | ccxt `status` | FIX `OrdStatus` (39) | FIX `ExecType` (150) on the event |
| --- | --- | --- | --- |
| `open`, no fill | `open` | `0` New | `0` New, at entry |
| `open`, `sealed` | `open` | `0` New, or `1` if part filled (FIX has no sealed state; `D` "Accepted for bidding" is for list bidding) | none |
| `open`, some fill | `open` | `1` Partially filled | `F` Trade, per fill |
| `open`, queued cancel | `open` | `6` Pending Cancel | `6` Pending Cancel |
| `open`, queued modify | `open` | `E` Pending Replace | `E` Pending Replace |
| `filled` | `closed` | `2` Filled | `F` Trade |
| `cancelled` | `canceled` | `4` Canceled | `4` Canceled |
| `expired` | `expired` | `C` Expired | `C` Expired |
| `replaced` (old order) | `canceled` | `4` Canceled | `5` Replace, on the new order's report |
| `rejected` (a placement) | `rejected` | `8` Rejected | `8` Rejected |
| a refused modify or cancel | unchanged | unchanged | `8` Rejected, on the request |

### Field mapping

| FBX | ccxt Order | ccxt Trade (a fill) |
| --- | --- | --- |
| `id` | `id` | `order` |
| `client_id` | `clientOrderId` | |
| `entered_at` | `timestamp`, `datetime` | |
| `market` | `symbol` | `symbol` |
| `side`, `tif` | `side`, `timeInForce` (`GTC`, `IOC`) | `side` |
| `price` (ticks) | `price` (USDT) | |
| `lots − cut_lots` | `amount` (BTC) | |
| `filled_lots`, `remaining_lots` | `filled`, `remaining` | |
| `filled_quote` | `cost` | |
| `avg_price` | `average` | |
| `fees_paid` | `fee.cost`, `fee.currency` `USDT` | |
| fill `id`, `time`, `price`, `lots`, `quote`, `fee` | `trades` | `id`, `timestamp`, `price`, `amount`, `cost`, `fee` |
| fill `liquidity` | | `takerOrMaker`: `aggressive` is `taker`, `passive` is `maker` |
| newest fill's `time` | `lastTradeTimestamp` | |

Ticks and lots convert by the market's `tick` and `lot`. `amount = filled + remaining` holds in
ccxt because `amount` is `lots − cut_lots`. `phase`, `requests` and `batch` go in `info`.

## Decisions for Rahul

1. **Lost modify and cancel-all answers.** Keep the `op` field deferred and reconcile through the
   order's `requests`, with an immediate modify's `expected` shown as not journaled
   (recommended for the pilot); or bring `op` and the request's terms (`expected`, and the
   requested price and lots) into the next record format, so every modify can be matched to its
   request. The second is a format change.
2. **Push transport.** Server-Sent Events with resume by position (recommended), or WebSocket.
3. **Slice order.** A, then B, then C (recommended). Slice A is what the pilot's testers need to
   trust an order's state.

## Done when

Each row is a test named for its outcome, against a real server and PostgreSQL. "Two accounts"
means A and B, each with orders, fills and requests, B's interleaved with A's.

1. **In flight.** A places a GTC buy; `GET /v1/orders/{id}` answers `open`, `unsealed`,
   `seals_at` the next grid time, its `client_id`, terms and `entered_at`, `requests` `[]`
   (`a_placed_order_reads_back_unsealed_with_its_next_seal`).
2. **Sealed, with queued cancels.** With the outcome held, the order reads `sealed` with the
   seal's position. Two cancels read as two `queued` requests and the order stays `open`. The
   outcome fills it: the first reads `refused` `already_filled`, the second likewise, the order
   `filled`. Again with an outcome that leaves it unfilled: the first `applied`, the second
   `refused` `already_cancelled` (`a_sealed_order_keeps_its_queued_cancels_until_the_outcome`).
3. **Each end.** One case per lifecycle row: filled; cancelled alone and by an immediate
   cancel-all; expired after a part fill, fills kept; replaced, with `replaced_by` and
   `replaces`; a rejected placement with `id` `null`, its `rejection` and `reason`, absent
   `requests` (`each_order_end_reads_back_with_its_record`).
4. **No-trade and hold.** After a no-trade and after a hold, a GTC order reads `open` and
   `unsealed`, an IOC order `expired` with no fills, and a buy's `fee_released` is its fee
   (`no_trade_and_hold_leave_gtc_open_and_expire_ioc`).
5. **Queued modifies.** On a sealed order with two queued modifies, the outcome part-fills it:
   the first reads `refused` `changed_by_fill`, the second applies to the size the outcome left
   and reads `applied`. A modify that would cross A's own order reads `refused` `self_trade` and
   the order is unchanged (`queued_modifies_apply_in_order_and_refusals_keep_the_outcomes_order`).
6. **Request terms.** An immediate size cut and an immediate replacement read their `price` and
   `lots`, `expected` `null` and `terms_missing` `["expected"]`; a queued modify and a refused
   one read all three (`modify_terms_show_what_the_journal_holds`).
7. **Exact quantities.** A buy of 10 lots at 10,200,000 cut to 6 remaining, then filled 2 at 9,900,000 and 1 at
   10,100,000 in two batches: `lots` 10, `cut_lots` 4, `filled_lots` 3, `remaining_lots` 3,
   `filled_quote` `"29900000"`, `avg_price` `"9966666.6667"`, `fees_paid` the two fees; with no
   fill `avg_price` is `null`; a tie at 0.5 of the last place rounds to even
   (`order_quantities_equal_the_sums_of_their_records`).
8. **Liquidity.** An order entered before the first seal, one entered while the previous outcome
   is held, and a replacement applied after an outcome each read `aggressive` on a fill in their
   joining batch; a size-cut order and one that rested into a later batch read `passive`
   (`a_fill_names_its_batch_time_and_liquidity`).
9. **Stable pages.** A traversal of `status=open`, `limit` 1: between pages an earlier order is
   cancelled and a new order is placed; every page answers as of the first page's position, the
   cancelled order still `open`, the new one absent; a new traversal shows both changes. A
   `client_id` chain that grows between pages likewise (`a_traversal_answers_as_of_its_first_page`).
10. **Filters and cursors.** `start` inclusive, `end` exclusive, `client_id`, `order` and
    `status` filter as specified; a bad cursor, a bad time and an unknown field are 400
    (`order_and_fill_filters_and_cursors_follow_their_grammar`).
11. **Two accounts.** For A: lists, counts, embedded fills and requests, every filter and every
    cursor show only A's; B's order id read by A, and as A's `order=` filter, is 404 `not_found`,
    the same as an unknown id; A's `unknown_order` refusal is in no order view
    (`each_account_sees_only_its_own_orders_and_fills`).
12. **Recovery.** A traversal whose cursor a recovery orphaned is 409 `off_chain` with
    `recovery` and `parent`; restarting from a checkpoint at or before `parent` returns every
    surviving entry once, including one between the checkpoint and the parent, and no orphaned
    one (`recovery_restarts_from_a_checkpoint_without_gaps_or_repeats`).
13. **Restart and restore.** After a restart, and after a snapshot restore, every view of a
    fixture with fills, queued requests and a replacement chain is the same
    (`order_views_are_the_same_after_restart_and_restore`).
14. **Seal state.** `GET /v1/markets` shows `scheduled` with `next_at`; `awaiting_outcome` with
    the batch while an outcome is held; `paused` `clock` in a clock fault and `records` in an
    outage, each `seal_skipped` listed; nothing past its watermark
    (`market_seal_state_shows_faults_and_skips`). `GET /v1/time` answers the clock's time and
    health, and `synced` false in a fault (`time_answers_the_clock_and_its_health`).
15. **Safe resends.** A repeated place answers the first and writes nothing; a repeated cancel
    while unsealed is refused `already_cancelled` at once (`safe_resends_change_nothing`).
16. **Slice B.** A batch answer matches its `outcome` record and names `historical_curves`
    (`public_batch_results_are_labelled_historical`); `GET /v1/markets` lists `tifs`, the limits
    and every reject name the API can answer (`markets_list_every_rule`); each README example's
    whole answer matches (`readme_examples_run`).
17. **Stream.** A cancel-all of three orders is one event with three views; a reconnect with
    `Last-Event-ID` replays every record after it, none before and none between replay and live;
    B's records never reach A's stream; an orphaned id gets one `off_chain` event and a close; a
    revoked key's stream closes (`the_stream_replays_resumes_and_isolates_accounts`).
18. **Market data and reference.** Candles and the ticker equal the outcomes' prices and volumes,
    with no candle for an interval without a clear (`candles_and_ticker_come_from_outcomes`); the
    contract test passes, and fails with a planted wrong response schema and a planted missing
    401 (`the_reference_matches_the_server`); a test order writes no record and reserves nothing,
    and one that would fail `funds` answers `funds` (`a_test_order_checks_and_writes_nothing`).
