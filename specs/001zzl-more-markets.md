# Plan 1zzl: more spot markets on the test pilot

Status: plan, 2026-12-31. Class A. List ETH/USDT, USDC/USDT, BNB/USDT, XRP/USDT,
then SOL/USDT, one release at a time. Use USDC as a base so each book shares the
existing USDT reserve, fee ledger and score currency. A bot can reuse USDT sizing
and see the USDC basis directly. BTC/USDC would require a second quote balance,
fee denomination, collateral budget and conversion for the same BTC inventory.

## 1. Markets and prices

| Market | Tick in USDT | Base lot | Price range in USDT | Max base per order | Test faucet per UTC day |
| --- | --- | --- | --- | --- | --- |
| BTC/USDT | 0.01 | 0.0001 | Current terms | Current terms | 0.1 BTC |
| ETH/USDT | 0.01 | 0.0001 | 0.01–100,000 | 2 ETH | 1 ETH |
| USDC/USDT | 0.000001 | 1 | 0.000001–10 | 10,000 USDC | 1,000 USDC |
| BNB/USDT | 0.001 | 0.001 | 0.001–10,000 | 20 BNB | 5 BNB |
| XRP/USDT | 0.0001 | 0.01 | 0.0001–100 | 10,000 XRP | 1,000 XRP |
| SOL/USDT | 0.0001 | 0.01 | 0.0001–10,000 | 200 SOL | 20 SOL |

The new limits are launch choices. All new books use a 10% collar, a 10,000 USDT
order value ceiling and at most 20 open orders per account per new book, within
the exchange-wide account and book limits. The existing rule charges the
aggressive order 4,000 micro-USDT and caps a sell fee at its proceeds. A tick
times a lot is one micro-USDT in every row. Use that identity to compute exact
quote cost without new rounding. Count base in integer asset units and use
decimal strings for wide wire amounts. Use ETH scale 18 and test USDC, BNB,
XRP and SOL scales 6, 18, 6 and 9 respectively. The test USDT grant remains
10,000 across the whole claim. Check current BTC terms and the old grants with
`rtk proxy grep -nE 'FAUCET|spec1\(' crates/fbx-core/src/engine.rs`.

Reuse the public book/ticker APIs and the existing reference freshness rules.
BTC keeps Coinbase Exchange level 1. ETH uses Coinbase Exchange level 1 with
Binance Spot's public 24-hour ticker bid/ask as backup. Use Binance and OKX's
public spot ticker for USDC, BNB, XRP and SOL in that order of preference for
each market. Take the book/ticker midpoint rounded down to that market's tick.
Validate symbol, positive sizes and prices, bid/ask ordering, provider
timestamp, verified TLS, timeout and body size. Try the other source when the
first has no usable quote. A fresh local clear takes precedence over the outside
mid. Reuse the existing clear age, quote age and future tolerance from
`rtk proxy grep -nE 'LAST_CLEAR_AGE|QUOTE_AGE|QUOTE_AHEAD' crates/fbx-budget/src/lib.rs`.
On loss of the reference, reject new risk and hold a crossing batch. Journal the
reference used for admission and at seal. BTC retains its existing price path.

Build or buy search, 2026-12-31. Looked up Coinbase product books, Binance Spot
market data and per-symbol filters, and OKX market tickers. Take the public
symbol and bid/ask fields. Keep the batch auction local.
[Coinbase book](https://docs.cdp.coinbase.com/api-reference/exchange-api/rest-api/products/get-product-book)
[Binance Spot market data](https://developers.binance.com/docs/binance-spot-api-docs/rest-api/market-data-endpoints)
[OKX ticker](https://www.okx.com/docs-v5/en/#rest-api-market-data-get-ticker)

The build sandbox received HTTP 200 and bid, ask and close time fields from
Binance for all five new symbols. Coinbase and OKX returned 403 here. Repeat
from the rehearsal network and establish freshness by repeated reads before
enabling a source. Probe with a GET of Coinbase `/products/ETH-USDT/book?level=1`,
Binance `/api/v3/ticker/24hr?symbol=ETHUSDT` (substitute each base) and OKX
`/api/v5/market/ticker?instId=ETH-USDT` (substitute each base).

## 2. One exchange, one journal

Keep one writer, hash chain, lease and publication cut. Each spot book owns its
orders, remembered client IDs, queues, seals and rotation. The account ledger
owns all assets, freezes and fees. An order's holds are spent or released only
by its book, and the shared available USDT prevents double reservation. A
rejected replacement restores the original hold. Client IDs are scoped to
account and book. Journal positions are exchange-wide.

Use format 3 and the typed book ID from plan 1zzk. Keep `BTC-USDT` in the journal
and add `ETH-USDT`. The switch to format 3 is the one `format_upgrade` of plan 1zzk
(rule 46); it names its exact format-2 parent and inherits the BTC rules. Each other
book is listed once, inside the generation, with immutable terms before journaled
admission (rules L1 and L2 below). Carry the book on every ETH order, change, fill, reserve, seal, outcome
and skip range, with the frozen references and seal/outcome boundaries needed
to replay without the feed. The new faucet transaction credits the recorded
set of enabled faucet assets from their test houses, all or none. There is one
claim per account and UTC day across all books and the existing exchange quota
still covers it. Automatic guest/agent funding uses the same path. Distinguish
paper ETH from any rails or existing ETH fee inventory.

Encoding 6 holds the venue balances and every book's live orders, queues,
rotation, replay cursors and pending seal (rule L4). Install readers before enabling
format 3. Restore the format-2 prefix with its current bytes and replay recorded
format-3 effects against seeded book state. Check the snapshot against its
journal cut. Keep the format-2 writer, shapes, old oracle and vectors. Switches,
cancels and recovery must still release holds coherently across a restart.

Issue 494's 500 ms grid produces two idle seal/outcome pairs per second per book
if copied, so six idle books would produce 24 records per second or 2,073,600 a
day. The BTC book retains its four records per second (345,600 a day). A new
empty book writes zero scheduled records, including during outages. A book with
live work seals on the grid. Coalesce missed adjacent slots of the same cause
into one range immediately before the next seal, order transition to idle or
recovery that closes that range. Reconstruct the grid from immutable rules and
the last boundary. Accept at most four scheduled idle records per second across
all six books, excluding venue maintenance and user requests. Issue 494 and
`rtk proxy grep -nE 'MIN_SEAL_INTERVAL|RECORDS_OUTAGE' crates/fbx-budget/src/lib.rs`
give the inputs. Multiply the per-slot count by 2 and by 86,400 for the day.

The pilot envelope is 2 CPUs and 2 GB. Use one shared order and queue budget,
with the existing BTC-only settings acting as exchange-wide caps when enabled.
The checked-in pilot default is 190 open orders (see
`rtk proxy grep -n pilot_book_open_max deploy/aws/ansible/pilot-inputs.yml`).
Process books in canonical order behind the same writer, with a bounded feed
task per symbol and existing bounded public histories. Gate each listing on a
2-CPU, 2-GB rehearsal with idle books, the full combined order cap, cold replay,
snapshot restore, outage and warm read traffic. Require peak memory below
1.5 GiB for the stack, no CPU-credit dependence, and every existing seal, record
and read budget to pass. Keep the smaller book set if any gate fails.

### Listing a book inside format 3 (rules L1 to L4)

L1. **One start record; `SpotUpgrade` is retired.** The first draft of the ETH groundwork
    (pull request 735) added a second start record for a format-3 generation, a
    `format_upgrade` with `purpose` `spot_markets` and no settlement house. Two start
    records could not both run on one chain, and a second feature would have needed a
    second switch. It was never written on any chain, so it is retired: `OptionsUpgrade`,
    plan 1zzk's `format_upgrade` (rule 46), starts every format-3 generation, and a
    `format_upgrade` of record format 3 carrying `purpose` is refused. Spot books are not a
    reason to switch; they are listed after the switch.

L2. **The listing record.** A spot book other than BTC/USDT enters a format-3 generation by a
    `book_listed` record of record format 3, with no account. Its body names the typed book id
    (`book`, for ETH `ETH-USDT`), its `base` and `quote`, `tick` and `lot` (in micro-USDT and
    base units), `min_price` and `max_price` in ticks, `max_lots`, `max_value`,
    `max_open_per_account`, `collar_bps` and `taker_fee`. It carries no `rule_version`: the generation's format
    decides the clearing rule (record format 2, section 9), so every `seal` of every spot book in a
    format-3 generation, ETH/USDT included, names rule version 3 and clears at the second price,
    and a listing that names a version is refused. The terms are the
    row of section 1's table for that book, and a record whose terms differ from the row is
    refused: this record does not choose limits, it pins them. ETH's row is tick 10,000
    micro-USDT (0.01 USDT), lot 100,000,000,000,000 wei (0.0001 ETH), prices 1 to 10,000,000
    ticks (0.01 to 100,000 USDT), `max_lots` 20,000 (2 ETH), `max_value` 10,000,000,000
    micro-USDT, 20 open orders, a 10% collar, and a fee of 4,000. A later book is a
    new row of the table and a new typed id, added by its own change with its own vector.
    The listing is admitted only in record format 3, so a format-1 or format-2 chain refuses
    it.

    Vector. `crates/fbx-journal/tests/record_lines_format3_shape.json`, line 4: the ETH
    listing after the upgrade, hash
    `fecb9ffa1725fa93d9c4218fbc5552e5bfcf35998a187be703b51d32c0865c93`. Refused: the same
    record in format 2, with another base, with `tick` 1, with `max_lots` 20,001 or with an
    account.

L3. **Listed once, before use.** A book is listed at most once in a generation, and no
    record that names the book (an order, a seal, an outcome, a rotation, a fill, a faucet
    claim that pays its asset) comes before its listing. A format-3 generation with no
    listing is valid (plan 1zzk, rule 47). Replay of the listing enables the book in the
    engine with its terms; replay of a second listing, or of a record of an unlisted book, is
    refused. Vector: chains 2 to 5 of the same file: ETH listed then ordered (valid), listed
    twice, an order before the listing, a seal before the listing (each refused).

L4. **Snapshots hold each listed book.** Encoding 6's `books` member (plan 1zzk, rule 48)
    maps the typed id to the lowercase hex of the book's CBOR state: the book's engine state
    (live orders, gone orders, rotation, orders opened this batch, sealed batch, queued
    requests and remembered answers, in the shape of encoding 3's engine) and the paper
    balances in its base asset, `[account, available, reserved]` by account rising. A book
    that is not listed has no entry, and an entry for a book that is not listed is refused.
    Vectors: `check/snapshot_encoding_6.json`.

Not yet built here: the replay of an ETH order, seal, outcome, fill and rotation, and the ETH
writer (section 4, step 2). The listing and the snapshot of a listed book are built so those
steps need no new start record, switch or snapshot encoding.

## 3. Clients and operations

Use an optional `market` selector with canonical symbols such as `ETH/USDT`.
Omission and explicit `BTC/USDT` retain the existing single-market result.
On `GET /v1/markets?market=all` return `{"markets":[...]}` in listing order.
An explicit market returns one object in the existing shape. Return 400 for an
unknown or unlisted selection and never fall through to BTC. Scope every market
read, order write and cancel-all to the selected book. Sign the selector as
part of a write and retain existing signing for requests that omit it. The
account response adds a per-asset list in the expanded view. Histories and
watermarks respect both the book filter and the acknowledged journal cut.

The leaderboard and agent league share one asset map. Use USDT at par and value
free plus held base with the latest eligible journaled mark at each valuation
cut. Value external flows at their event mark, defer flows awaiting their first
eligible mark, and keep those accounts unranked while any required asset is
unpriced. Use the same marks at daily and weekly boundaries on replay. Sum
fees and turnover in micro-USDT and preserve existing BTC-only scores.

Keep the operator bot on the existing BTC configuration until ETH launch.
Then use one quote configuration per market with per-book spread, size and
inventory caps and the existing total USDT inventory and loss ceilings across
the portfolio. Subtract open buy reserves and fees before sharing budget in
listing order. Work with the venue's free balances, cancel quotes on a missing
reference, and cancel all configured books on a bot risk stop. ETH runs with
the same aggregate budget as BTC alone. Prove quote and cancel behavior with
one test seat before funding the paper bot.

Enable new markets only through an explicit per-exchange setting on a faucet
journal with no rails and no mainnet or certification terms. On disable, stop
admission and drain sealed orders, then cancel open orders. Keep balances and
history visible. All assets and activity in this release are test-only. Real
money needs asset and network review, licensed and monitored price sources,
approved custody adapters, key and signer controls, deposit and withdrawal
finality and recovery rules, per-asset limits, reconciliation and regulatory
approval. This plan leaves those for a separate release.

## 4. Build and acceptance

1. ETH engine and format-3 contract. Run the same auction in both books with
   different rotations and overlapping client IDs. Exhaust the shared USDT from
   both sides, settle and cancel, and round-trip canonical ETH records. Refuse
   the same book ID in formats 1 and 2. Run the existing format-2 lines and
   writer hash replay test byte for byte.
2. ETH writer, append and snapshot. Add SQL and independent replay checks.
   Prove place, seal, fill, cancel, restart and reconcile, including interruption
   at every atomic boundary, wrong book references, paper-only activation,
   outside-feed failure and zero ETH records when idle.
3. Ship the ETH public API first. Test `market=all`, the legacy result, ETH on
   every market route against a large mixed journal, and caps and quotas at the
   public boundary. Update OpenAPI, the two llms files, skill, docs and bump MCP.
   Exercise the leaderboard, league and operator risk limits before enablement.
4. Add a shared Market and Trade selector on the page. Check reads, order
   ticket and cancellation after switching books, including slow responses.
5. Add USDC, BNB, XRP and SOL one at a time. Repeat the balance, valuation,
   fallback-feed, replay and capacity gates for each, including a USDC depeg.
