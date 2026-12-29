# Plan 1zzi: public market data and a user's own fill and order history

Status: plan, 2026-12-29. Class A: read models over the journal and the clearing path; no
record, record field, replay rule or snapshot encoding changes. Base: origin/main 75665777.

## 1. What exists today

`GET /v1/markets` and `GET /v1/live` are the only public reads (`crates/fbx-api/src/http.rs:2609-2611`).
A bot sees only the reference price in `/v1/markets`. There is no public trade list, no candles,
no resting book, and no typed fill or order history: `/v1/history` returns raw records oldest
first. Spec 1 part 2 already names `/v1/trades` (`specs/001-api-and-accounts.md:397`); it was
never built, and this plan gives it the newer shape below.

Spec 1 rule 13 is the gate (`specs/001-crypto-batch-demo.md:345-442`): before a seal nothing of
the open batch is public, and an outcome is public only once the archive has its segment
(`Writer::acknowledged`) and, under record format 2, a `segment_confirmed` covers it
(`Writer::confirmed().1`, the oldest unconfirmed outcome; `crates/fbx-api/src/service.rs:2494-2508`).
Everything in this plan is served as of the last public batch outcome, never the open batch.
Spec 1 defines passive and aggressive orders, not one aggressor side for a batch, so a trade
row has no aggressor field.

## 2. Build or buy (searched 2026-12-29)

Binance's spot market-data routes (`/api/v3/trades`, `/api/v3/klines`, `/api/v3/depth`) and
Coinbase's product routes (trades, candles, book by level) set the usual shape: newest-first
trade lists, interval OHLCV candles, and level 1, 2 and 3 book views. No library replaces a few
JSON routes over the existing journal; this plan follows those route names and field shapes,
with FBX's integer prices and decimal-string volumes (`specs/001-api-and-accounts.md:379-383`).

## 3. Routes

All public reads answer `Cache-Control: no-store`, take the per-network limit like
`GET /v1/backup-position` (100 requests a second for each address unit by default;
`AppConfig::peer_requests_per_second`), and carry `watermark` and `generation`. A signed read
uses `Scope::Read` (`read` or `trade` key, or an AAL2 session) and the existing account limit.

| Route | Who | Answer |
| --- | --- | --- |
| `GET /v1/trades?limit=&before=` | anyone | `{trades: [{position, batch, time, price, volume}], next}`; every public outcome with `result` `clear`, newest first by outcome sequence; `price` in integer ticks, `volume` as a decimal string in lots; `position` is the outcome record, `batch` its seal position, `time` the outcome record's time; `before` is an exclusive outcome sequence, `limit` defaults to 100 and is 1 to 1,000, `next` is the last returned sequence when older trades exist else `null` |
| `GET /v1/candles?interval=&limit=&before=` | anyone | `{interval, candles: [{start, open, high, low, close, volume}], next}`; intervals `1m`, `5m`, `1h`, `1d` (required); buckets start on UTC interval boundaries; OHLC are the first, highest, lowest and last clear price in the bucket by outcome sequence, `volume` their summed lots as a decimal string; no bucket with no clear; newest first; `before` is an exclusive outcome sequence, `limit` defaults to 100 and is 1 to 1,000; `next` is the earliest outcome sequence of the oldest returned bucket when older candles exist else `null`, so a page never splits one bucket |
| `GET /v1/book?depth=` | anyone | `depth` is required: `1` gives `{bids: [{price, size}], asks: [{price, size}]}` best bid and offer only; `2` gives the top 20 levels a side with sizes summed per price (`BOOK_LEVELS_SHOWN` in `fbx-budget`), bids high to low and asks low to high; `3` gives each resting order `{price, size, batch}` in the same order, `batch` its priority batch (the seal sequence it joined), with no account or order id; `size` is a decimal string in lots; taken from the book after the last public batch outcome (clear, no-trade or hold), never an order of the open batch; before any public outcome both lists are empty |
| `GET /v1/fills?limit=&before=` | read | `{fills: [{position, time, order, price, lots, fee, liquidity}], next}` for the caller's account, newest first by fill sequence; `fee` micro-USDT as an integer, `liquidity` `"arriving"` when the order joined the fill's batch and `"resting"` otherwise (spec 1 rule 7); `before` exclusive fill sequence, `limit` 1 to 1,000 (default 100) |
| `GET /v1/orders/history?limit=&before=` | read | `{entries: [{position, time, kind, body}], next}` for the caller's account, newest first by sequence, of the order kinds `order_accepted`, `order_rejected`, `order_modified`, `order_replaced`, `order_cancelled`, `order_expired`, `cancel_all`, `request_queued`, `request_refused`, `fee_released` and `fill` (a fill entry also carries `liquidity`); `before` exclusive sequence, `limit` 1 to 1,000 (default 100) |

`next` on `fills` and `orders/history` is the last returned sequence when older records exist
else `null`. A repeated or malformed query field is 400 `body` or `range` as other routes.

## 4. How the read models are kept

- **Trades, candles, fills and order history** are reads of the journal database with the
  existing kind and account indexes (`journal_kind_seq`, `journal_account_seq`; migrations V6
  and V4). A public read is bounded by `LOOKUP_BOUND`. The public gate is the same
  `public_at` rule as `/v1/markets`, published to the API as the oldest unconfirmed outcome;
  the highest public outcome sequence is the lesser of the acknowledged head and one below
  that unconfirmed outcome. Fills' liquidity compares the order's joining seal with the
  outcome that produced the fill: `arriving` when no `seal` record lies between the order's
  acceptance sequence and the batch's seal, `resting` otherwise.
- **The resting book** is kept in memory: `Book::settle` copies the remaining live orders that
  have a priority batch into a bounded ring of the last 64 public outcome snapshots after the
  outcome transaction's own state is built (after its queued requests apply), so the clearing
  path pays one small copy and no database work beyond the existing transaction. The writer's
  last public outcome snapshot is published to the API on the service turn's existing watch;
  a restart rebuilds it from replay, and a snapshot restore seeds it from the restored book.
  No migration is needed.
- A snapshot before the first public outcome is empty. `GET /v1/live` is unchanged.

## 5. Checks (each red before its code)

Rust, `crates/fbx-api/tests/http.rs` (and unit tests in `crates/fbx-server/src/book/tests.rs`
for the ring):

| Id | Test |
| --- | --- |
| T1 | `public_trades_are_clears_newest_first_paged_by_sequence`: two clears and a no-trade; `trades` lists the clears newest first with batch position, time, price and volume; `before` and `limit` page without repeats or gaps; no aggressor field |
| T2 | `public_trades_and_candles_wait_for_a_public_outcome`: under a cut archive (format 2 confirmation and format 1 bucket copy) a new clear is not shown until public, then appears |
| C1 | `candles_summarize_clears_into_utc_buckets_and_page_without_splitting_one`: clears in two 1m buckets give OHLCV, a bucket with no clear is absent, and a second page with `before` returns the older bucket whole |
| C2 | `candles_require_a_known_interval`: a missing, repeated or unknown interval is 400 |
| B1 | `book_depth_one_two_and_three_show_resting_orders_never_the_open_batch`: after a clear leaves a bid and an ask resting, depth 1 gives best each side, depth 2 sums two orders at one price, depth 3 lists each order with its batch; an order placed in the next open batch does not appear |
| B2 | `book_three_carries_no_account_or_order_id`: no field in a depth-3 answer equals an account id or order id |
| B3 | `book_is_as_of_the_last_public_outcome`: during a cut archive the previous public resting book is still served; before any public outcome both sides are empty |
| B4 | `book_survives_a_restart`: a fresh writer on the same journal serves the same book |
| F1 | `fills_are_the_accounts_own_newest_first_with_fee_and_liquidity`: a resting sell and an arriving buy both fill; each sees only its own fill, with fee and `resting` or `arriving`, newest first, paged by `before` |
| F2 | `orders_history_lists_the_accounts_order_events_newest_first`: accepted, modified, cancelled and fill records appear as entries newest first with `next`, and another account's records never appear |
| L1 | `market_reads_share_the_network_limit`: with a peer limit of 2 a second, the third public market read is 429 `rate` |
| O1 | `public_market_reads_answer_no_store_without_credentials` |

## 6. Not built here: the stream item

The slice's fifth item says "the existing live stream (find how `/v1/live` is pushed)". There
is no live stream: `GET /v1/live` is the health answer `{"state": ...}`
(`crates/fbx-api/src/unavailable.rs:236-242`), checked by the rollout and the page's liveness,
and spec 1 puts streaming data out of scope (`specs/001-crypto-batch-demo.md:809`). Changing
that route would break its contract; a public push feed would be a new route (`/v1/stream`,
Server-Sent Events) in its own plan. This plan leaves `/v1/live` unchanged.

## Open question for the owner

- Recommended: leave `/v1/live` as the health answer and build a new `GET /v1/stream` SSE route
  for clear trades and the top of the resting book in a later plan. Alternative: extend
  `/v1/live` to switch to SSE when `Accept: text/event-stream` is sent.
