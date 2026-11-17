# Spec 1r: order views

Status: draft, after Codex review round 3. It adds read views over records the journal already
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

Read from the routes on main (8d4be44e) and measured on `https://cert.fbatchex.com` on
2026-11-17. Built: markets, balance, `GET /v1/orders/open` (with priority `batch`, `seq`,
`fee_reserved` and `queued` requests, but not whether an order is sealed, and nothing once it
closes), `GET /v1/history` (raw journal lines), place, modify, cancel, cancel-all, the faucet,
session, deposits and withdrawals, and the backup position. Specified, not built: `/v1/chain`,
`/v1/batches/{gen}/{seq}`, `/v1/trades` and the session key routes (spec 1 part 2). Missing: a
single-order read (`GET /v1/orders/1` is 405), order and fill history, a server time, and the
seal schedule with its faults.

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

A rejected placement never became an order. Its fields are its own:

| Field | Value |
| --- | --- |
| `id` | `null` |
| `rejection` | the position of its `order_rejected` record, its only identity |
| `client_id`, `side`, `price`, `tif`, `reason` | from that record |
| `requested_lots` | that record's `lots`: the size asked for |
| `entered_at` | that record's `time` |
| `status` | `rejected` |

It has no `lots`, quantities, `phase`, `requests` or `fills`. A place repeated with the same
`client_id` answers that rejection again (spec 1 rule 2).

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
| `fee_reserved` | micro-USDT the order holds for its fee, a decimal string | a buy holds its joining batch's fee from entry until that batch's outcome, an immediate cancel or a replacement; otherwise `"0"` (below) |
| `fee_released` | micro-USDT outcomes gave back, a decimal string | the sum of the order's `fee_released.released` |

**Invariant, for every accepted order:** `lots = filled_lots + cut_lots + remaining_lots`; a
record that would break it is a break (section 2). An
immediate cancel's fee release is inside its balance block, which names no order (record format
1, "Fee releases"), so `fee_released` counts outcome releases only.

**The fee a buy holds comes from records at the watermark, never from a later seal.** A batch's
rule version is fixed when it opens, at the `seal` before it or at the launch (record format 2,
section 9), so the open batch's version is known before its own `seal` exists:

- a format-1 generation: version 1 (its `launch` says so);
- a format-2 launch: version 2 for every batch;
- after a `format_upgrade`: version 1 for the batch open at the upgrade, until the first `seal`
  after it; version 2 from then on;
- a recovery keeps its parent's versions.

Versions 1 and 2 both set the trading fee at 4,000 micro-USDT (spec 1 rule 7; record format 2,
section 9). So an unsealed or sealed buy holds `"4000"` until its joining batch's outcome. A
later rule version with another fee must say how its fee is found before this view can show it.

### Liquidity

A fill is `aggressive` when it is in the order's **joining batch** and `passive` otherwise
(spec 1 rule 7). The joining batch is the batch of the first `seal` of the order's book after
its entry record, on the active chain. So:

- an order entered before the first seal ever joins the first batch;
- an order entered while batch N awaits its outcome joins N+1, since N's seal came before it;
- a replacement applied after N's outcome is a new order and joins the next batch;
- a size cut keeps the entry record, so it keeps the joining batch: an order cut before its first
  seal is still aggressive there, and one cut after resting into a later batch is passive there;
- a skipped seal writes no `seal` record and moves nothing.

## 2. Where each field comes from

Every view is a **projection**: a fold over the active chain's records in journal order, by the
rules of section 1. It never reads the writer's live state.

- **The head.** The projection's head is the last position H of the active chain such that every
  record from the launch to H, inherited generations included, is archive-acknowledged, is in
  the projection, and was checked: each record parses, names its `prev`, and fits the outcome
  transaction order below. Orphaned records are never in it.
- **The as-of position.** An answer is computed as of one position: the head when the first
  request of a traversal arrived. That position is its `watermark`. No answer shows a record
  after it, and the bucket holds every record up to it.
- **The account's own records** give almost everything: `order_accepted`, `order_rejected`,
  `order_modified`, `order_replaced`, `order_cancelled`, `order_expired`, `cancel_all`,
  `request_queued`, `request_refused`, `fill` and `fee_released`.
- **Records with no account** give three things, never their other content:
  - **A fill's batch and execution time.** A `fill` does not name its batch. An outcome
    transaction is its `outcome` record, then its fills by order id (record format 1,
    "Records 4's order"). So a fill's outcome is the `outcome` record of the same book that
    directly precedes the run of fills it is in, on the active chain. Any other record there is
    a broken journal (below). The outcome gives
    `batch` (`batch_gen`, `batch_seq`) and the execution time (its `time`, spec 1 rule 13).
  - **Phase and liquidity** need the book's `seal` and `outcome` positions.
  - **The market's seal state** (section 3) needs `seal`, `seal_skipped` and `outcome`.
- **Rule versions** give the fee for `fee_reserved`, from records at the watermark (section 1).
- **Time entered** is the entry record's `time` (spec 1 Records 2). **Market** is the book as
  `GET /v1/markets` shows it (`BTC/USDT`), what Rahul calls the feed code.
- **Refusals are resolved where they happened.** A `request_queued` or `request_refused` names
  an order by number. The projection resolves that number at the request's own position on the
  active chain: it belongs to an order view only if the record at that sequence number, before
  the request, is the caller's `order_accepted` or `order_replaced`. An `unknown_order` refusal
  never belongs to any order view, even if a recovery later gives its number to a real order.

### Building, restore and a broken journal

- **The whole chain, every start.** The writer's snapshot holds none of this projection. So at
  each start the projection scans the whole active chain from the journal database, from the
  launch through inherited generations, the part before the writer's snapshot included, and
  orphans excluded. After a restore from the bucket, it scans what the restore loaded.
- **The projection-backed routes** are `GET /v1/orders/{id}`, `GET /v1/orders`,
  `GET /v1/fills`, `GET /v1/stream`, and slice B's and C's public views. `GET /v1/markets`,
  `GET /v1/time` and `GET /v1/history` are not: they stay up in every state below. That
  exemption is from the projection's `building` and `broken` answers only, not from the records
  gate: in a records outage, or once the writer has stopped, `GET /v1/markets` still answers 503
  `records_unavailable` or 503 `stopped` as spec 1 part 2 says, so `views` is shown only when the
  gate lets it answer.
- **Never partial.** Until the scan reaches the head, every projection-backed route answers 503
  `{"code":"records","state":"building"}` with the error's usual `watermark` and `generation`.
- **A break.** The projection stops at the first of these, at rebuild or while consuming new
  records, and never skips it:
  - a record that does not parse, does not chain to its `prev`, or breaks the outcome
    transaction order, two fills of one outcome out of ascending order id included (record
    format 1, "Records 4's order");
  - a journal that ends before the acknowledged head: `at` is the first position missing. Its
    sequence number follows the last record taken (1 for an empty journal); its generation is
    the one the segment index gives that sequence number, or the acknowledged head's when it is
    the acknowledged head itself. When neither gives it, as when a recovery's first record is
    lost with its segment row, no position is invented: `at` names the last record taken
    (`null` for an empty journal) and the body adds `acknowledged`, the acknowledged head's
    position token;
  - a record whose quantities do not fit: a fill or a size cut past the order's remaining lots,
    or a sum past its integer type. The projection checks every sum and never clamps one;
  - a segment the archive's segment index names (the walk spec 1n's verifier uses) that the
    bucket lacks or whose digest fails.

  A page of records is taken whole or not at all: its records and the state they leave are
  published together, and an answer reads them together, so no answer shows a record of a page
  that breaks.

  Every projection-backed route then answers 503
  `{"code":"records","state":"broken","at":"<position token>","segment":"<key>"}`, the same body
  each time. `at` is the failing record, or the first position of the missing or invalid segment;
  `segment` is that segment's key, or `null` for a bad record. Nothing is served from the part
  before it. The on-call is paged. It recovers only at a restart whose scan verifies the whole
  chain. A writer restore that cannot load a segment fails as spec 1 Records 6 says: then the
  server does not start at all, and nothing here is served.
- **Health in `GET /v1/markets`.** It gains `views`: `{"state":"ready"}`, `{"state":"building"}`,
  or `{"state":"broken","at":…,"segment":…}` with the two fields of the 503 body, and
  `acknowledged` when the 503 body has it. Its static
  fields (market, tick, lot, interval, fee, maximum lots, and slice B's rules) are always shown.
  While `building` or `broken`, `seal.last_seal`, `seal.last_outcome`, `seal.after_outcome_of`
  and `seal.skipped` are `null`, and `seal.state` is the live pause if there is one, else
  `unknown`.
- **The rebuild budget.** Slice A's spike measures the scan's time per million records on the
  certification host. If a full scan of the expected pilot journal would push a restore past
  spec 1's one-hour target (Records 6, "Targets"), a projection checkpoint is decision 4.
  **Measured 2026-11-17** on the build box, in a release build, with the test PostgreSQL and a
  local MinIO, on a synthetic journal of 300,000 records cut into segments of 10 records:
  reading, parsing and chain-checking the records took 14.3 s (about 48 s per million); fetching
  and comparing every segment, 32 at a time, took 12.2 s for 30,000 segments (about 41 s per
  100,000); listing the bucket took 1.2 s for 30,000 keys. So a million records in segments of
  10 take about 1.5 minutes here, far inside one hour, and decision 4 is not needed at this
  size. The same measurement on the certification host, against S3, is due before slice A
  merges: a fetch from S3 takes longer than one from a local MinIO.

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
- A cursor is never authorization. Ownership is checked for the signed-in account at the
  cursor's as-of position, whatever account made the cursor. A cursor built from another
  account's positions returns only the caller's entries, and its errors are the same as for any
  other cursor.
- The stream (section 5) carries only the caller's records and views derived from them, never
  an `outcome`'s curves or another account's fill.

## 3. Slice A: pilot-blocking

### `GET /v1/orders/{id}`

Who: `read`. One order, every field of section 1: `id`, `client_id`, `market`, `side`, `price`,
`lots`, `tif`, `entered_at`, `entered_position`, `status`, `phase` (with `seals_at` or `batch`),
`priority_batch`, `seq`, the quantities, `replaces`, `replaced_by`, `ended` (`null`, or
`{position, time, by}`, `by` one of `fill`, `cancel`, `cancel_all`, `expiry`, `replace`),
`requests`, `fills` (as `GET /v1/fills` shows them), `updated_at` and `updated_position` (the
newest record about the order). As of the head (section 2). `fills` and `requests` each hold at
most their first 1,000 entries, the list maximum (`fbx_budget::HISTORY_PAGE_MAX`); `fill_count`
and `request_count` give the totals. An order with more fills shows `fills_more`, the path
`/v1/fills?order=<id>` that pages the rest; its further requests are in `GET /v1/history`.

### Lists: `GET /v1/orders` and `GET /v1/fills`

Who: `read`. Orders oldest first by entry position, rejected placements in their place. Fills
oldest first by fill position.

| Query field | Orders | Fills |
| --- | --- | --- |
| `status` | `open`, `closed` (every status but `open`) or `all` (default) | |
| `client_id` | the chain of section 1 | |
| `order` | | one of the caller's orders |
| `start`, `end` | on `entered_at`, in Unix microseconds (decimal); `start` inclusive, `end` exclusive | on `time` |
| `limit` | 1 to 1,000, default 500 | likewise |
| `cursor` | the `next` of the page before; absent on a first page | likewise |
| `after` | a position token; a first page starts after it (a checkpoint, below) | likewise |

Any other field, or a value outside its grammar, is 400 `body` or `range`. Every query value
fits the signed request target's grammar (spec 1 part 2, "Signing a request", item 2): letters,
digits, `_` and `-` only. That is why times are integers and positions are tokens.

- **Tokens.** A **position token** is the base64url encoding, without padding, of 24 bytes: the
  generation (16 bytes) and the sequence number (8 bytes, big-endian). A **cursor** is the
  base64url encoding, without padding, of 81 bytes: a version byte (1), the as-of position (24
  bytes), the last entry's position (24 bytes), and the SHA-256 of the traversal's filters
  (`status`, `client_id`, `order`, `start`, `end`, `limit`, in that order, each `name=value`
  joined by `&`, absent ones left out). Each value has one spelling, so equal cursors are
  equal strings. `next` is a cursor; the server returns it and the client sends it back unchanged.
- **One traversal, one as-of position.** The first page fixes its as-of position at the head.
  Every later page answers as of that same position, with the same filters. So an entry's
  membership and status cannot change during a traversal, and pages never repeat or skip one. A
  new traversal sees later changes. A last page has `next` `null`.
- **Each page checks its cursor in full.** `cursor` and `after` together are 400 `body`. Then:

| Case | Answer |
| --- | --- |
| not base64url, not 81 bytes, or an unknown version byte | 400 `range`, `problem` `malformed` |
| the filters' digest is not this request's filters | 400 `range`, `problem` `filters` |
| the last entry's position is after the as-of position | 400 `range`, `problem` `order` |
| either position is after the head, in the head's generation | 400 `range`, `problem` `future` |
| either position names a generation that was never on the active chain nor on the part a recovery orphaned, at any sequence number | 400 `range`, `problem` `generation` |
| either position was orphaned by a recovery: past that recovery's parent, in the parent's generation or one of the generations of the segments it lists as orphaned | 409 `off_chain`, `orphaned` `as_of` or `after`, with `recovery` and `parent` |

  A position token in `after` is checked the same way, with `problem` naming it.
- Each order entry is as `GET /v1/orders/{id}`, without `fills` and `requests`, plus
  `fill_count` and `request_count`.
- **A page's work is bounded by its limit, not the account's history.** The projection keeps
  each account's entries indexed by position, by `client_id`, and by whether and where each
  order ended. A page with no filter, with `client_id`, or with one `status`, visits about its
  `limit` entries after a logarithmic search; `client_id` with another filter walks that
  client id's entries and checks the rest. A `status=open` page also visits the orders that
  ended after its as-of position, and a `status=closed` page skips them, so a first page does
  neither. A `start` or `end` page is narrowed by a binary search while the account's entry
  times rise with their positions, as the writer stamps them within a run (spec 1 Records 2);
  after a clock stepped back across a restart it visits every entry of the range. Each order
  keeps its fold through its newest record, and one after every
  `fbx_budget::FOLD_CHECKPOINT_EVERY` (1,000) of its records. An answer as of the head folds
  nothing; one as of an older position starts from the newest kept fold at or before it and
  folds fewer than 1,000 of the order's records. A page folds only the orders it shows: whether
  an entry matches its filters, and whether a next page exists, is read from the indexes, so a
  page folds fewer than `limit` × 1,000 records. A kept fold holds at most 1,000 requests and
  the positions of those still queued among them; whether a cancel came from a cancel-all is
  read from the order's own records. So every kept fold has a size bounded by the list
  maximum, whatever the order's history. `GET /v1/fills` pages the same way, by position, by
  `order`, and by outcome time, and folds nothing. The seal fields of `GET /v1/markets` are
  found by binary search and list at most `fbx_budget::SEAL_SKIPS_SHOWN` (100) skips. A read that cannot compute a quantity
  answers 503 `records_unavailable`. No checked record yields one: a read either repeats, on
  the same records, a sum the record's check already made, or cannot overflow (an average
  divides before it scales to 4 places), and the journal encodes no time past the year 9999,
  so every record time can be written.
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
- **Off the chain.** A cursor or token naming a position a region-loss recovery orphaned is
  409 `off_chain`, with `orphaned`, `recovery` (the recovery record's position) and `parent`
  (the position it continues from). An orphaned as-of position is refused even when the last
  entry's position survived.
- **What the client does.** It drops every entry it holds whose position is off the active chain.
  It picks its newest **checkpoint** at or before `parent`: a position it read at or before
  `GET /v1/backup-position`'s, which no recovery can roll back (spec 1 rule 15, "Reconciling").
  It starts a new traversal with `after=` that checkpoint's position token and drops entries it
  already holds by position. Nothing between the checkpoint and the parent is skipped, and
  nothing is counted twice.
- A client keeps each reply until the backup position passes its watermark, and rechecks the
  active chain on reconnect, on an error and on a new generation (spec 1 rule 15).

### `GET /v1/time`

Who: anyone. `{time, clock}`: `time` is the server's synchronised clock now, as the journal
writes times; `clock` is `{synced, error_ns}` from the last chrony reading (spec 1 Records 7).
It reflects no record and waits for nothing. A clock reading that cannot be written as a time
(after the year 9999) answers 503 `clock`; `seals_at` and `next_at` are then `null` whatever
seal time the schedule last held, and the seal state shows `paused` with reason `clock`. Reads
of the views still answer while the projection holds.

### Seal state in `GET /v1/markets`

`GET /v1/markets` gains `seal`. Its record fields are as of the projection's head (section 2),
which is also the answer's watermark; while the projection is `building` or `broken` they are
`null` and `views` says why. `state` is live service state, not a record.

| Field | Meaning |
| --- | --- |
| `state` | `scheduled`; `awaiting_outcome` (`batch` is sealed, its outcome not yet acknowledged); `paused` with `reason` `clock` (a clock fault) or `resuming` (the writer is journaling missed times); or `unknown` while the views are not `ready` (section 2). A records outage and a stopped writer are not states here: then the whole answer is spec 1 part 2's 503 `records_unavailable` or `stopped` |
| `next_at` | the next scheduled seal on the interval's grid (spec 1 rule 1), **an estimate**: the writer seals then only if nothing is paused and the previous batch's outcome and queued requests are done |
| `after_outcome_of` | while a batch awaits its outcome, that batch (spec 1 rule 4) |
| `last_seal` | `{batch, scheduled, time}` from the newest `seal` |
| `last_outcome` | `{batch, position, result, time}` from the newest `outcome` |
| `skipped` | the `seal_skipped` records since the newest seal, newest first, at most `fbx_budget::SEAL_SKIPS_SHOWN` (100), each `{position, scheduled, reason}`; reserves stay held through them (spec 1 rule 4) |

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

Server-Sent Events (section 7). One event per record that changes any of the caller's views.

- **Which records.** Each record of the caller's account. And each record with no account that
  changes one of the caller's views: a `seal` (its open orders turn `sealed`) and an `outcome`
  (they turn `unsealed` again, or wait for their fills). An account with no changed view gets no
  event for it. A `seal_skipped` changes no view: `seals_at` is an estimate made at each read.
- **The event.** Its `id` is the record's position token (section 3). Its data is the record's
  `kind` and **every view of the caller's it changed**: each order (as `GET /v1/orders/{id}`,
  without nested lists) and each fill. A `cancel_all` is one event carrying every order it
  cancelled or queued a cancel for. A `seal` is one event carrying every order of the caller's it
  sealed. An outcome transaction gives one event for the `outcome` and one for each record of
  the caller's in it (each fill, release, expiry, balance and queued request). Views are as of
  that record. An accountless record's event carries only the caller's views, never the record's
  own content (no curves).
- **Key clients.** A key client signs the `GET` as any read. To reconnect it sends a **new**
  signed `GET` with a fresh nonce and its resume position as `after=<position token>` in the
  signed target. Its old signed request, sent again, is refused by the first check it fails, in
  spec 1's order (part 2, "Signing a request", item 3): 401 `generation` after a recovery, 401
  `timestamp` once it is more than 5 seconds from the server's clock, otherwise 401 `nonce` at
  admission. `Last-Event-ID` is not a signed field, so a signed request that carries it is
  refused 400 `unsigned_header`, a code this spec adds to spec 1 part 2's catalog (Endpoints
  item 5) for a header that would change a signed request's meaning without being signed.
- **Browsers.** A browser uses its AAL2 session cookie, which an `EventSource` sends. Its
  automatic reconnect sends `Last-Event-ID`, which is honoured for session requests only; `after`
  and `Last-Event-ID` both present and different is 400 `body`.
- A revoked key or an ended session closes the stream at once; its next connect is refused.
- **Where it starts.** At the resume position. With none, at the head, sending only later
  records.
- **Replay, then live, with no gap.** The server takes the head H (section 2) at connect, sends
  every event the rules above select for the caller after the resume position through H from the
  journal (its own records, and each seal or outcome that changed one of its views), then every
  later such event as the head passes it. Each record is sent once per connection, in
  journal order. Across reconnects delivery is at least once: a client drops an event whose
  position it already has.
- **A bad position** is checked as a list's `after` is (section 3). One malformed, future or of
  the wrong generation is 400 before the stream opens. One a recovery orphaned gets a single
  `off_chain` event with `recovery` and `parent`, and the stream closes; the client resumes from
  its checkpoint (section 3).
- **While building or broken** (section 2) the stream is refused 503 with the projection's body;
  an open stream that meets a broken record sends one `records` event with that body and closes.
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

`POST /v1/orders/test` runs a place's checks against the writer's state and writes no record. Its
answer waits until the archive acknowledges the head it was checked at, as a write's does. A pass does not promise acceptance: funds, the reference, the book and the batch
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
4. **A projection checkpoint**, only if slice A's spike finds a full scan too slow for the
   one-hour restore target (section 2): keep the projection's state in the bucket at a verified
   position so a restore scans only after it. This adds a stored object the restore must check,
   and is not built unless the measurement needs it.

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
   `replaces`; a rejected placement with `id` `null`, its `rejection`, `requested_lots` and
   `reason`, and no `lots` (`each_order_end_reads_back_with_its_record`).
4. **No-trade and hold.** After a no-trade and after a hold, a GTC order reads `open` and
   `unsealed`, an IOC order `expired` with no fills, and a buy's `fee_released` is `"4000"`
   (`no_trade_and_hold_leave_gtc_open_and_expire_ioc`).
5. **Queued modifies.** On a sealed order with two queued modifies, the outcome part-fills it:
   the first reads `refused` `changed_by_fill`, the second applies to the size the outcome left
   and reads `applied`. A modify that would cross A's own order reads `refused` `self_trade` and
   the order is unchanged (`queued_modifies_apply_in_order_and_refusals_keep_the_outcomes_order`).
6. **Request terms.** An immediate size cut and an immediate replacement read their `price` and
   `lots`, `expected` `null` and `terms_missing` `["expected"]`; a queued modify and a refused
   one read all three (`modify_terms_show_what_the_journal_holds`).
7. **Exact quantities and the fee held.** A buy of 10 lots at 10,200,000 cut to 6 remaining,
   then filled 2 at 9,900,000 and 1 at 10,100,000 in two batches: `lots` 10, `cut_lots` 4,
   `filled_lots` 3, `remaining_lots` 3, `filled_quote` `"29900000"`, `avg_price`
   `"9966666.6667"`, `fees_paid` the two fees; with no fill `avg_price` is `null`; a tie at 0.5 of
   the last place rounds to even. Before its first seal, an unsealed buy holds `fee_reserved`
   `"4000"`, also in the batch open across a `format_upgrade`, read from records at the
   watermark with no later seal in the journal (`order_quantities_equal_the_sums_of_their_records`).
8. **Liquidity.** Each reads `aggressive` on a fill in its joining batch: an order entered before
   the first seal; one entered while the previous outcome is held; a replacement applied after an
   outcome; an order cut before its first seal. An order cut after resting into a later batch,
   and one that rested without a cut, read `passive` (`a_fill_names_its_batch_time_and_liquidity`).
9. **Stable pages.** A traversal of `status=open`, `limit` 1: between pages an earlier order is
   cancelled and a new order is placed; every page answers as of the first page's position, the
   cancelled order still `open`, the new one absent; a new traversal shows both changes. A
   `client_id` chain that grows between pages likewise. A traversal that crosses a generation
   boundary pages through both generations with no gap
   (`a_traversal_answers_as_of_its_first_page`).
10. **Cursor checks.** One case per row of the cursor table: a malformed token, an unknown
    version byte, changed filters, `after` past `as_of`, a future position, a wrong generation,
    an orphaned `as_of` with a surviving `after`, and an orphaned `after`; each answers its
    status, code and `problem` or `orphaned`. `cursor` with `after` is 400 `body`. `start`
    inclusive, `end` exclusive, `client_id`, `order` and `status` filter as specified; a time with
    a colon is refused by the target grammar
    (`cursors_are_checked_in_full_and_filters_follow_their_grammar`). On a chain with a
    recovery, a token whose generation was never on the chain is 400 `generation` at a sequence
    number past the recovery and at one past the head, and a token of the orphaned generation is
    409 `off_chain` (`a_forged_generation_is_not_an_orphan`). A page with `limit` 1 on an account
    of 2,000 orders, filtered so that none or one matches, visits at most a few entries more than
    its limit, and an order with more fills than the list maximum shows the first 1,000 and
    `fills_more` (`a_page_visits_about_its_limit_and_nested_lists_are_capped`). A limit-1 page
    as of a position before most of an order's 5,000 records folds fewer than 1,000 of them
    (`an_old_as_of_folds_less_than_one_checkpoint_span`). An order with no fills or requests,
    exactly 1,000 of each, and 1,001 of each shows at most 1,000 of each with the totals in
    `fill_count` and `request_count`, and `fills_more` only past 1,000
    (`nested_lists_are_capped_at_none_the_cap_and_one_more`). A limit-1 page over three orders
    that each need 999 records folded at its as-of position folds fewer than 1,000, and a
    limit-2 page fewer than 2,000 (`a_page_folds_only_the_orders_it_shows`). After 5,000
    queued cancel-alls against one order, its fold and every kept fold hold at most 2,000
    entries, counted over every collection a fold has (`a_kept_fold_has_a_bounded_size`). From a pinned seed, an order's records mixing
    modifies, queued and refused requests, cancel-alls, fills, fee releases and a replace, across
    a recovery that orphans a suffix, fold from the kept folds to what a full fold gives at
    every multiple of 1,000 records and one either side (`a_fold_from_a_checkpoint_equals_a_full_fold`).
    The seal fields over 5,000 outcomes and skips read at most a few hundred records
    (`seal_state_reads_a_bounded_part_of_history`).
11. **Two accounts.** For A: lists, counts, embedded fills and requests, every filter and every
    cursor show only A's; B's order id read by A, and as A's `order=` filter, is 404 `not_found`,
    the same as an unknown id; a cursor A builds from B's positions returns only A's entries. A's
    `unknown_order` refusal for a number a recovery later gives to one of A's orders stays in no
    order view, and a refusal naming B's order is in none of A's
    (`each_account_sees_only_its_own_orders_and_fills`).
12. **Recovery.** A traversal whose cursor a recovery orphaned is 409 `off_chain` with
    `recovery` and `parent`; a new traversal with `after=` a checkpoint at or before `parent`
    returns every surviving entry once, one between the checkpoint and the parent included, and
    no orphaned one (`recovery_restarts_from_a_checkpoint_without_gaps_or_repeats`).
13. **Restart and restore.** A fixture with closed orders, fills, queued requests and a
    replacement chain **before** a snapshot, more after it, and an orphaned suffix from a
    recovery. After a restart, and after a snapshot restore, every view is the same and no
    orphaned entry appears; until the scan reaches the head `GET /v1/orders/{id}`,
    `GET /v1/orders` and `GET /v1/fills` each answer 503 `building`
    (`order_views_are_rebuilt_from_the_whole_verified_chain`). A restore from the bucket alone
    waits on a restore of the journal from the bucket, which does not exist yet (issue #146);
    its row is open until that lands. A segment the index
    names, removed from the bucket, and another with a changed byte, each while the writer runs on
  a complete local journal it has already restored: each projection scan stops with
    `broken`, `at` the segment's first position token and `segment` its key; `GET /v1/markets`
    still answers, with that `views` and its record fields `null`; a restart with the segment
    put back serves again (`a_missing_or_invalid_segment_breaks_the_views_but_not_markets`). A
    writer restore from a bucket missing that segment does not start the server, as spec 1
    Records 6 says (`a_restore_missing_a_segment_does_not_start`, waiting on issue #146).
14. **A broken journal.** A record that breaks the outcome transaction order, planted once before
    a start and once while the server consumes new records: every projection-backed route and
    the stream answer the same 503 `broken` body with `at`, `GET /v1/markets` shows `views`
    `broken`, no entry before or after it is served, and a restart on a repaired chain serves
    again (`a_broken_journal_stops_every_view_with_one_answer`). Two fills of one outcome in
    descending order id, in a chain and bucket otherwise whole, break the views at the second
    (`two_fills_out_of_order_break_the_views`); a journal whose rows end before the
    acknowledged head breaks them at the first missing position, and never serves or spins
    (`a_journal_short_of_the_acknowledged_head_breaks_the_views`); that position is in the
    new generation when the lost record starts it, is the launch position for an empty
    journal, and when no segment row gives it, `at` is the last record taken with
    `acknowledged`, `null` for an empty journal
    (`a_short_journal_names_its_first_missing_position`). A fill past an order's remaining lots
    and a size cut past them are breaks at that record (`a_quantity_that_does_not_fit_is_a_break`),
    and a fill past them in a chain and bucket otherwise whole stops every projection-backed
    route with the 503 `broken` body at that fill
    (`a_quantity_that_does_not_fit_breaks_every_route`). No test reaches the read-side 503
    `records_unavailable`, for the reason section 3 gives. A read held while the projection
    takes a page whose last record is bad answers 503 `broken`, never the page's earlier
    records (`a_read_never_sees_a_page_that_breaks`).
15. **Seal state.** `GET /v1/markets` shows `scheduled` with `next_at`; `awaiting_outcome` with
    the batch while an outcome is held; `paused` `clock` in a clock fault, each `seal_skipped`
    listed; nothing past its watermark. In an outage `GET /v1/markets` answers 503
    `records_unavailable`, as today
    (`market_seal_state_shows_faults_and_skips`). `GET /v1/time` answers the clock's time and
    health, and `synced` false in a fault (`time_answers_the_clock_and_its_health`). With a
    scheduled seal held and the clock then past `9999-12-31T23:59:59.999999Z`, `GET /v1/time`
    is 503 `clock`, `GET /v1/markets` shows `paused` `clock` with `next_at` `null`, and an
    unsealed order's `seals_at` is `null` in its detail and in the list
    (`a_clock_past_year_9999_is_a_clock_fault`). With 100 and with 101 skips since the newest
    seal, the list holds the newest 100, newest first, and as of an older position it holds
    the 100 before that position (`the_seal_state_lists_the_newest_skips`).
16. **Resends.** A repeated place answers the first and writes nothing. A cancel resent while
    the order is unsealed is refused `already_cancelled` at once. A cancel resent while it is
    sealed writes a second `request_queued`; after an unfilled outcome the first is `applied`
    and the second `refused` `already_cancelled`, after a full fill both are `refused`
    `already_filled` (`resends_do_what_the_table_says`).
17. **Slice B.** `GET /v1/chain`, `GET /v1/batches/{gen}/{seq}`, the batch list and
    `GET /v1/trades` each answer from a fixture of three batches (a clear, a no-trade, a hold):
    every field equals its record, the batch list and trades page with cursors and no gaps, a
    batch's `historical_curves` name it, the open batch appears nowhere, and no account id or
    order id is in any of them (`public_batch_results_match_their_records`). `GET /v1/markets`
    lists `tifs`, the limits and every reject name the API can answer (`markets_list_every_rule`).
    Each README example's whole answer matches (`readme_examples_run`).
18. **Stream.** A cancel-all of three orders is one event with three views. Records written while
    a stream replays arrive once, in order, with none lost between replay and live. No event is
    sent before the archive acknowledges its record. A key client reconnects with a fresh nonce
    and `after=` its last id and gets every later record; its old signed request sent again
    within 5 seconds is refused 401 `nonce`, and after more than 5 seconds 401 `timestamp`; a
    signed request with `Last-Event-ID` is 400 `unsigned_header`. A seal, a no-trade and a hold,
    each with no request of A's between, each reach A's stream as one event carrying A's changed
    orders, and an account with no open order gets none of them. A client disconnected across a
    seal and an outcome that change its orders gets both events on reconnect. A browser session
    resumes with `Last-Event-ID`. B's records never reach A's stream; an orphaned id gets one
    `off_chain` event and a close; a revoked key's stream closes
    (`the_stream_replays_resumes_and_isolates_accounts`).
19. **Market data and reference.** Candles and the ticker equal the outcomes' prices and volumes,
    with no candle for an interval without a clear (`candles_and_ticker_come_from_outcomes`). The
    contract test passes for every route, including real checks that a read route refuses no
    auth with 401, a trade route refuses a read key with 403, and each documented 400 and 409 is
    the real answer; it fails with a planted wrong response schema, a planted missing 401 and a
    planted undocumented route (`the_reference_matches_the_server`). A test order writes no
    record and reserves nothing, and one that would fail `funds` answers `funds`
    (`a_test_order_checks_and_writes_nothing`).
