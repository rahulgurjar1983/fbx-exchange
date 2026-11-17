# Spec 1r: order views

Status: draft, before its Codex review rounds. It adds read views over records the journal
already holds. No new record kind, no new field, no change to replay or to any snapshot
encoding.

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

An order has two separate states and a list of requests. A single status field cannot carry
all three, so the API shows them apart (FIX and ccxt are mapped from them in section 7).

### Lifecycle

`status` is one of these. Each is decided by records alone.

| `status` | When | Record that sets it |
| --- | --- | --- |
| `open` | accepted, some size left, not ended | `order_accepted`, or `order_replaced` for the new order |
| `filled` | no size left after a fill | the `fill` that takes `remaining_lots` to 0 |
| `cancelled` | a cancel took effect | `order_cancelled`, or the `cancel_all` whose `cancelled` array names it |
| `expired` | an IOC order after its batch's outcome | `order_expired` |
| `replaced` | a modify changed its price or raised its size | the `order_replaced` whose `order` names it |
| `rejected` | a placement the writer refused | `order_rejected` |

- **Fills and an end can both happen.** An IOC order can fill part of its size and then expire.
  A good-till-cancelled order can fill part, rest, and be cancelled later. The order keeps its
  fills and its `filled_lots`; `status` names how it ended.
- **No-trade and hold leave orders open.** After a no-trade or a hold, a good-till-cancelled
  order stays `open` and takes part in the next seal. An IOC order expires after any outcome
  (spec 1 rule 4).
- **A fee release is not an end.** `fee_released` gives back an unfilled buy's fee reserve after
  its batch. The order can stay `open` (spec 1 rule 7).
- **Self-trade is a rejection.** The later of two crossing orders of one account is refused
  `self_trade` (spec 1 rule 6). A placement shows it as `rejected`. A queued modify that would
  cross shows it as a refused request (below), and the order stays as it was. There is no
  self-trade fill and no self-trade expiry.

### Batch phase

`phase` applies only while `status` is `open`:

- `unsealed`: the order is in the open batch, or rests into it. It takes part in the next seal.
  `seals_at` is the market's next scheduled seal (section 3), an estimate, not a promise.
- `sealed`: the order is in batch `batch` (the position of that batch's `seal` record), from the
  seal until that batch's `outcome` record. It can still fill. A cancel or modify against it is
  queued (spec 1 rule 4).

`priority_batch` and `seq` stay as `GET /v1/orders/open` shows them today: the batch that gives
the order its time priority (spec 1 rule 8), and the order's sequence number.

### Requests

`requests` lists every modify and cancel the writer took against the order, oldest first. Each
has `kind` (`modify` or `cancel`), the `position` of the record that took it, and `state`:

- `applied`: it took effect. Its `applied_position` is the `order_modified`, `order_replaced` or
  `order_cancelled` record (or the immediate `cancel_all`).
- `queued`: the order was sealed. It waits for the batch's outcome. **A queued cancel is not yet
  a cancellation**: the outcome can fill the order first, and the cancel then ends `refused`
  with `already_filled`.
- `refused`: the writer refused it, with `reason` (a reject name). A queued modify can be
  refused after the outcome with `changed_by_fill`, `funds`, `self_trade`, `collar`,
  `no_reference`, `too_large` or `zero_size`. **A refused modify leaves the order exactly as it
  was** (spec 1 rule 4).

A modify also shows the `price`, `lots` and `expected` it asked for. A request queued by
cancel-all has `kind` `cancel` and its `position` is the `cancel_all` record.

### Replacement chains

- Lowering the size keeps the order's `id` (`order_modified`).
- Changing the price or raising the size ends the order as `replaced` and makes a new order
  with a new `id`: the `order_replaced` record's own sequence number (record format 1,
  section 4).
- The old order shows `replaced_by` (the new id). The new order shows `replaces` (the old id).
  Both keep the first order's `client_id`, `side` and `tif`.
- `GET /v1/orders?client_id=` returns the **whole chain**, oldest first: the first accepted
  order and every replacement. The live one, if any, is the one whose `status` is not
  `replaced`.

### Rejected placements and rejected modifies

- A **rejected placement** has no order id: no order was ever accepted. It is listed with `id`
  `null`, `rejection` (the position of its `order_rejected` record, its only identity), its
  `client_id`, its terms and its `reason`. A place repeated with the same `client_id` answers
  that rejection again (spec 1 rule 2).
- A **rejected modify** is a refused request on an order that keeps its id and its state.

### Quantities and units

Prices are integer ticks of 0.01 USDT, as the API already uses. Sizes are integer lots. One tick
times one lot is exactly one micro-USDT, so quote amounts are exact.

| Field | Meaning | Source |
| --- | --- | --- |
| `lots` | the size the order was entered with | `order_accepted.lots`, or `order_replaced.lots` |
| `remaining_lots` | the size still unfilled; on an ended order, the size that was left when it ended | the entry size, cut by each `order_modified.lots` (the new remaining size), less every later fill |
| `filled_lots` | lots filled | the sum of the order's `fill.lots` |
| `filled_quote` | micro-USDT filled, a decimal string | the sum of `fill.price × fill.lots` |
| `avg_price` | `filled_quote ÷ filled_lots`, in ticks, a decimal string with 4 places, rounded to the nearest, ties to even; `null` with no fill | the fills |
| `fees_paid` | micro-USDT, a decimal string | the sum of the order's `fill.fee` |
| `fee_reserved` | micro-USDT the order holds now for its fee, a decimal string; `"0"` once ended | the writer's state, as `GET /v1/orders/open` reads it today |
| `fee_released` | micro-USDT given back by outcomes, a decimal string | the sum of the order's `fee_released.released` |

An immediate cancel gives the fee reserve back inside its balance block, which names no order
(record format 1, "Fee releases"). So `fee_released` counts only outcome releases. The
balance records in `GET /v1/history` show the rest.

## 2. Where each field comes from

Every view is a read model of records the journal already has.

- **The account's own records** give almost everything: `order_accepted`, `order_rejected`,
  `order_modified`, `order_replaced`, `order_cancelled`, `order_expired`, `cancel_all`,
  `request_queued`, `request_refused`, `fill` and `fee_released`. These are the records
  `GET /v1/history` already returns.
- **Three fields need records with no account**, which history does not return:
  - A fill's **batch** and **execution time.** A `fill` record does not name its batch. It is
    written in its outcome's transaction, right after the `outcome` record and the other fills
    by order id (record format 1, "Records 4's order"). So a fill's outcome is the nearest
    `outcome` record before it in the journal. The outcome gives `batch` (`batch_gen`,
    `batch_seq`, the seal's position) and the execution time (the outcome record's `time`,
    spec 1 rule 13).
  - A fill's **liquidity**: `aggressive` or `passive` (spec 1 rule 7). An order is aggressive in
    the batch it joined: its entry record (`order_accepted` or `order_replaced`) comes after the
    `seal` record before its batch's seal. It needs the `seal` records.
  - The **market's seal state** (section 3) needs `seal`, `seal_skipped` and `outcome` records.
- **Live state** comes from the writer, as `GET /v1/orders/open` and `GET /v1/balance` already
  read it: `phase`, `fee_reserved`, and the market's faults (clock, records outage).
- **Time entered** is the entry record's own `time`, the writer's synchronised clock at
  acceptance (spec 1 Records 2). For a replacement it is the `order_replaced` record's time;
  the first order's time is on the first order of the chain.
- **Market** is the order's `book`, shown as `GET /v1/markets` shows it (`BTC/USDT`). It is
  what Rahul calls the feed code.

No field needs new data. The one thing these views cannot do is answer "did my lost modify
or cancel-all apply?" by an operation id: that `op` field is deferred to a later record format
(spec 1 part 2, Endpoints item 3). Section 4 says how a tester reconciles without it, and
decision 1 asks Rahul whether to keep that deferral.

### Consistency

- Every answer carries `watermark` and `generation` (spec 1 part 2, Endpoints). Each field
  reflects the journal exactly through the watermark and nothing after it. A live field
  (`phase`, `fee_reserved`) is read in the same service-task turn as the watermark.
- Every answer that reflects a record waits until the archive acknowledges its watermark
  (spec 1 part 2, Endpoints item 2). So no answer shows a record the bucket does not hold.
- A reader is the account's owner only. Another account's order id is 404 `not_found`, the
  same as an id that does not exist, so a caller learns nothing about other accounts.
- Retention: the journal keeps every record, so the views cover every order on the active
  chain since the launch, the generations a recovery inherited included.

## 3. Slice A: pilot-blocking

### `GET /v1/orders/{id}`

Who: `read`. Answers one order: every field of section 1. `id`, `client_id`, `market`, `side`,
`price`, `lots`, `tif`, `entered_at`, `entered_position`, `status`, `phase` (with `seals_at` or
`batch`), `priority_batch`, `seq`, `remaining_lots`, `filled_lots`, `filled_quote`,
`avg_price`, `fees_paid`, `fee_reserved`, `fee_released`, `replaces`, `replaced_by`, `ended`
(`null`, or `{position, time, by}` with `by` one of `fill`, `cancel`, `cancel_all`, `expiry`,
`replace`), `requests`, `fills` (each as `GET /v1/fills` shows it), `updated_at` and
`updated_position` (the latest record about the order).

- An id that is not an accepted order of the caller's is 404 `not_found`. A rejected placement
  has no id; it is read through `GET /v1/orders?client_id=`.
- An order that is still in flight is visible at once: the answer to its `POST /v1/orders`
  waits for the archive, and so does this read.

### `GET /v1/orders`

Who: `read`. The account's orders, oldest first by entry position, rejected placements
included in their place.

- Query: `after_gen` and `after_seq` (together, exclusive; both absent means from the start),
  `status` (`open`, `closed` or `all`; default `all`; `closed` is every status but `open`),
  `start` and `end` (times as the journal writes them, `YYYY-MM-DDThh:mm:ss.ffffffZ`, on
  `entered_at`, `start` inclusive and `end` exclusive), `client_id`, and `limit` (1 to 1,000;
  default 500). Any other field, or one outside its grammar, is 400 `body` or `range`.
- Each entry is the order as `GET /v1/orders/{id}` shows it, without `fills` and `requests`,
  plus `fill_count` and `request_count`.
- `next` is the entry position of the last entry, in its own generation. A page with no entries
  has `next` `null`. Pages never repeat or skip an entry, also while new orders arrive.
- Cursors follow `GET /v1/history`'s rules: a `after_gen` that is not the generation at
  `after_seq`, and that no recovery explains, is 400 `range`; a position a recovery orphaned is
  409 `off_chain` with `recovery`.
- `client_id=` returns the whole chain of section 1, or the one rejected placement.

### `GET /v1/fills`

Who: `read`. The account's fills, oldest first by fill position. Each fill:

| Field | Source |
| --- | --- |
| `id` | the `fill` record's position (spec 1 rule 13: a buy's is its trade report's transaction id) |
| `order` | `fill.order` |
| `market`, `side` | the order, through its chain |
| `batch` | the outcome's `batch_gen` and `batch_seq` |
| `outcome` | the outcome record's position |
| `price`, `lots` | `fill.price`, `fill.lots` |
| `quote` | `price × lots` micro-USDT, a decimal string |
| `fee` | `fill.fee`, micro-USDT, a decimal string |
| `liquidity` | `aggressive` or `passive` (section 2) |
| `time` | the outcome record's `time`: the execution time. This is not the publication time of the public trade report, which is a later record (spec 1 rule 13) |

- A fill is one order's result in one outcome, with the exchange as counterparty (spec 1
  rule 7). It is not a pair of matched orders.
- Query: `after_gen`, `after_seq`, `order`, `start`, `end` (on `time`) and `limit`, with
  `GET /v1/orders`' rules; `next` likewise.

### `GET /v1/time`

Who: anyone. `{time, clock}`: `time` is the server's synchronised clock now, as the journal
writes times; `clock` is `{synced, error_ns}` from the last chrony reading (spec 1 Records 7). It
reflects no record and waits for nothing.

### Seal state in `GET /v1/markets`

`GET /v1/markets` gains `seal`:

- `state`: `scheduled`, `awaiting_outcome` (batch `batch` is sealed and its outcome is not
  committed), or `paused` with `reason` `clock` (a clock fault), `records` (a records outage),
  `resuming` (the writer is journaling the scheduled times it missed) or `stopped`.
- `next_at`: the next scheduled seal time on the interval's grid (spec 1 rule 1). It is **an
  estimate**: the writer seals then only if nothing is paused and the previous batch's outcome
  and its queued requests are done. While a batch awaits its outcome, `after_outcome_of` names
  it, as spec 1 rule 4 says the page shows it. While paused, `next_at` is still the grid time
  and will be skipped.
- `last_seal`: `{batch, scheduled, time}` from the newest `seal` record.
- `last_outcome`: `{batch, position, result, time}` from the newest `outcome` record.
- `skipped`: the `seal_skipped` records since the newest seal, newest first, at most 100, each
  `{position, scheduled, reason}`. A skipped time holds every reserve in place (spec 1 rule 4).
- The record fields are read as of the answer's watermark, the last acknowledged position that
  `GET /v1/markets` already carries, so they never show an unarchived record. `state` and its
  `reason` are live.

### Recovery and lost answers

A tester must know which calls are safe to send again and how to check the others.

| Call | Safe to resend? | How to check instead |
| --- | --- | --- |
| `POST /v1/orders` | yes, with the same `client_id`: the repeat answers the first request and changes nothing (spec 1 rule 2) | `GET /v1/orders?client_id=` |
| `DELETE /v1/orders/{id}` | yes in effect: a second cancel is refused `already_cancelled` (or `already_filled`, `already_expired`) and writes only a refusal record | `GET /v1/orders/{id}`, its `requests` |
| `PATCH /v1/orders/{id}` | **no** (spec 1 part 2, Endpoints item 3) | `GET /v1/orders/{id}`: its `requests`, and `replaced_by` if it was replaced |
| `DELETE /v1/orders` | **no**: a second call cancels orders placed after the first | `GET /v1/orders?status=open` and each order's `requests` |
| every read | yes | |

- A write answered 503 `records_unavailable_pending` has no result. The tester reads the order
  after the outage, as above.
- **Off the chain.** A reply whose watermark a region-loss recovery orphaned can be rolled back.
  A client keeps each reply until `GET /v1/backup-position` passes its watermark, and checks the
  active chain on reconnect and on a new generation (spec 1 rule 15, "Reconciling"). A cursor
  off the chain is 409 `off_chain` with `recovery`; the client reads again from there.

## 4. Slice B: public results and the rules

- Build the public views spec 1 part 2 already specifies: `GET /v1/chain`,
  `GET /v1/batches/{gen}/{seq}` and `GET /v1/trades`. Add `GET /v1/batches?after_gen=&after_seq=&limit=`
  listing outcomes oldest first, with the same paging rules.
- **These are historical, not live depth.** A batch's `curves` are that sealed batch's aggregate
  demand and supply (spec 1 rule 13). Orders placed, cancelled or filled after it change the book,
  so the curves are not the current book. The answer and its documentation say "historical
  aggregate curves of batch N". No price, volume or order of the open batch is computed for
  publication (spec 1 rule 13, "Before the seal").
- **The rules in one call.** `GET /v1/markets` already gives tick, lot, seal interval, taker fee
  and maximum lots. It gains only what is missing: `tifs` (`gtc`, `ioc`), the request limits in
  force (the configured requests per second and the key-management and withdrawal limits,
  spec 1k B6), and `rejects`, every reject name with one line on what it means.
- **Working examples.** `crates/fbx-api/README.md` gains one signed read and one signed place
  for a trade key, and one answer for each error class (400, 401, 403, 404, 409, 429, 503), each
  checked by a test that sends it to a real server.

## 5. Slice C: push, market data, reference, test order

In this order:

1. **User stream.** `GET /v1/stream` as Server-Sent Events (section 7). Each event is one of the
   account's records, with the order or fill view it changed. Its SSE `id` is the record's
   position. A client resumes with `Last-Event-ID` and gets every event after that position,
   replayed from the journal, then live ones. Delivery is at least once: a client drops an event
   whose position it already has. A position off the chain answers an `off_chain` event with
   `recovery`, then closes. Events wait for the archive like every answer.
2. **Candles and ticker.** `GET /v1/candles?interval=` (1 minute, 1 hour, 1 day) and
   `GET /v1/ticker`, both from `outcome` records only: open, high, low and close of the clear
   prices in the interval, and the sum of their volumes. An interval with no clear has no
   candle. The ticker is the last clear and the 24 hours of outcomes before now.
3. **The reference.** An OpenAPI 3.1 document generated from the routes (section 7), served at
   `GET /v1/openapi.json`, with every error code and an example per route. A stock renderer
   serves it as a page on the certification host. A test fails if a route is missing from the
   document or the document names a route the server does not serve.
4. **Test order, last.** `POST /v1/orders/test` runs a place's checks against the state now and
   writes no record. Its limits: a pass does not promise acceptance, since funds, the reference,
   the book and the batch can change before a real place; it reserves nothing; it counts against
   the same rate limit as a place.

## 6. Out of scope

Order lists (OCO, OTO), stop and trailing orders, smart order routing, margin, and an indicative
price before the seal (spec 1 rule 13).

## 7. Build or buy

| Need | Existing standard or tool | Choice |
| --- | --- | --- |
| Order and trade shapes for client libraries | ccxt's unified Order and Trade structures ([ccxt Manual, "Order Structure" and "Trade Structure"](https://github.com/ccxt/ccxt/blob/master/wiki/Manual.md), read at ccxt `cc0344b8`) | a **mapping target**, not FBX's native names: `fbx-ccxt` maps FBX's views to it (table below). Its one `status` cannot carry `sealed` or a queued request |
| Status and execution vocabulary | FIX 4.4 `OrdStatus` (tag 39) and `ExecType` (tag 150) ([FIXopaedia, FIX 4.4 tag 39](https://www.b2bits.com/fixopaedia/fixdic44/tag_39_OrdStatus_.html), [tag 150](https://www.b2bits.com/fixopaedia/fixdic44/tag_150_ExecType_.html)) | a **mapping target** for the table below; no FIX session is built |
| Push with resume | Server-Sent Events: `id` and `Last-Event-ID` reconnection are in the standard ([WHATWG HTML, "Server-sent events"](https://html.spec.whatwg.org/multipage/server-sent-events.html)) | use it for the user stream: resume by position is the standard's own mechanism, and it runs over the HTTPS the API already uses. WebSocket would need a resume protocol of our own |
| API reference | OpenAPI 3.1 ([OpenAPI Specification 3.1.0](https://spec.openapis.org/oas/v3.1.0)); `utoipa` 6.0.0 with `utoipa-axum` 0.3.0 generates it from axum routes ([utoipa docs](https://docs.rs/utoipa/), [utoipa-axum docs](https://docs.rs/utoipa-axum/); versions from the crates.io API on 2026-11-17); `aide` 0.15.1 is the alternative | `utoipa` and `utoipa-axum`: the document is generated from the routes, so it cannot drift from them. Versions to be pinned at the slice's spike |
| Rendering the reference | Redoc (MIT; OpenAPI 3.1 support marked basic in its 2.x README) ([Redocly/redoc](https://github.com/Redocly/redoc)) | Redoc's standalone HTML, pinned, served as a static page. The slice's spike renders our document with it and records what it does not show |

### Status mapping

| FBX | ccxt `status` | FIX `OrdStatus` (39) | FIX `ExecType` (150) on the event |
| --- | --- | --- | --- |
| `open`, `unsealed`, no fill | `open` | `0` New | `0` New, at entry |
| `open`, `sealed` | `open` | `0` New (FIX has no sealed state; `D` "Accepted for bidding" is for list bidding, not this) | none |
| `open`, some fill | `open` | `1` Partially filled | `F` Trade, per fill |
| `open` with a queued cancel | `open` | `6` Pending Cancel | `6` Pending Cancel |
| `open` with a queued modify | `open` | `E` Pending Replace | `E` Pending Replace |
| `filled` | `closed` | `2` Filled | `F` Trade |
| `cancelled` | `canceled` | `4` Canceled | `4` Canceled |
| `expired` | `expired` | `C` Expired | `C` Expired |
| `replaced` (the old order) | `canceled` | `4` Canceled | `5` Replace, on the new order's report |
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
| `lots` | `amount` (BTC) | |
| `filled_lots`, `remaining_lots` | `filled`, `remaining` | |
| `filled_quote` | `cost` | |
| `avg_price` | `average` | |
| `fees_paid` | `fee.cost`, `fee.currency` `USDT` | |
| fill `id`, `time`, `price`, `lots`, `quote`, `fee` | `trades` | `id`, `timestamp`, `price`, `amount`, `cost`, `fee` |
| fill `liquidity` | | `takerOrMaker`: `aggressive` is `taker`, `passive` is `maker` |
| the latest fill's `time` | `lastTradeTimestamp` | |

Ticks and lots convert by the market's `tick` and `lot`. `phase`, `requests` and `batch` have
no ccxt field; `fbx-ccxt` keeps them in `info`.

## Decisions for Rahul

1. **Lost modify and cancel-all answers.** Keep the `op` field deferred, and reconcile through
   `GET /v1/orders/{id}` and its `requests` (recommended); or bring `op` into the next record
   format so a lost modify can be looked up by its id. The second is a format change.
2. **Push transport.** Server-Sent Events with resume by position (recommended), or WebSocket.
3. **Slice order.** A before B before C, as above (recommended). Slice A is what the pilot's
   testers need to trust an order's state.

## Done when

Each is a test named for its outcome, and each fails without its code.

1. **An order is visible in flight.** A place answers, and `GET /v1/orders/{id}` at once shows
   it `open`, `unsealed`, with `seals_at` the next grid time and its `client_id`, terms and
   `entered_at` (`a_placed_order_reads_back_unsealed_with_its_next_seal`).
2. **A sealed order shows its batch.** With the outcome held, the order reads `sealed` with the
   seal's position; a cancel then reads as a `queued` request and the order stays `open`;
   after the outcome fills the order, the cancel reads `refused` `already_filled` and the order
   `filled` (`a_sealed_order_keeps_its_queued_cancel_until_the_outcome`).
3. **Each end is told apart.** One test case per row of the lifecycle table: filled, cancelled
   (alone and by cancel-all), expired after a part fill with its fills kept, replaced with
   `replaced_by` and `replaces`, and a rejected placement listed with `id` `null` and its
   rejection position (`each_order_end_reads_back_with_its_record`).
4. **A queued modify can fail.** A modify queued on a sealed order that the outcome part-fills
   reads `refused` `changed_by_fill`, and the order keeps the size the outcome left; a modify
   that would cross the account's own order is refused `self_trade` and the order is unchanged
   (`a_refused_modify_leaves_the_order_as_it_was`).
5. **The numbers are exact.** After fills at two prices across two batches, `filled_lots`,
   `remaining_lots`, `filled_quote`, `fees_paid` and `fee_released` equal the sums of the
   records, and `avg_price` is rounded half to even at 4 places, `null` with no fill
   (`order_quantities_equal_the_sums_of_their_records`).
6. **History pages and filters.** Orders and fills read oldest first, `next` neither repeats nor
   skips an entry while orders arrive between pages, `status`, `start`, `end` and `client_id`
   filter as specified, and `client_id` returns a whole replacement chain
   (`order_history_pages_without_gaps_and_filters`, `fills_page_without_gaps_and_filter_by_order`).
7. **A fill names its batch and its liquidity.** Each fill's `batch` is its outcome's seal
   position and its `time` the outcome's; an order entered in the batch reads `aggressive`, one
   that rested into it `passive` (`a_fill_names_its_batch_time_and_liquidity`).
8. **Only the owner reads.** Another account's order id and a missing id both answer 404
   `not_found`, alike (`another_accounts_order_is_not_found`).
9. **The views survive a restart, a restore and a recovery.** The same answers come back after a
   restart and after a snapshot restore; a cursor a recovery orphaned is 409 `off_chain` with
   `recovery` (`order_views_are_the_same_after_restart_restore_and_recovery`).
10. **Seal state tells the truth.** `GET /v1/markets` shows `scheduled` with `next_at`;
    `awaiting_outcome` with the batch while an outcome is held; `paused` with `clock` in a
    clock fault and `records` in an outage, with each `seal_skipped` listed; and no record past
    the watermark (`market_seal_state_shows_faults_and_skips`). `GET /v1/time` answers the
    clock's time and health (`time_answers_the_clock_and_its_health`).
11. **Resending is safe where the table says so.** A repeated place answers the first; a
    repeated cancel is refused `already_cancelled` and changes nothing else
    (`safe_resends_change_nothing`).
12. **Slice B.** Batches, trades and chain answer as spec 1 part 2 says; the batch answer labels
    its curves historical (`public_batch_results_are_labelled_historical`); `GET /v1/markets`
    lists `tifs`, the limits and every reject name (`markets_list_every_rule`); each README
    example runs against a real server (`readme_examples_run`).
13. **Slice C.** A stream resumed with `Last-Event-ID` replays every event after it and none
    before, and a client that drops repeats sees each record once
    (`the_stream_resumes_from_its_last_event`); candles and the ticker equal the outcomes'
    prices and volumes (`candles_and_ticker_come_from_outcomes`); every served route is in the
    OpenAPI document and nothing else is (`the_reference_matches_the_routes`); a test order
    writes no record and reserves nothing (`a_test_order_writes_nothing`).
