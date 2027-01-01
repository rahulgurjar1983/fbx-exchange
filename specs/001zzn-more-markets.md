# Plan 1zzn: more spot markets, with USDT and USDC as pricing currencies

Status: plan, amended 2027-01-01. Class A. Renumbered from 1zzl (the guest plan's
number); code and vectors citing "1zzl L1 to L4" mean this plan.

The owner decided on 2027-01-01: "Stable coins e.g. usdt usdc, should be treated as
pricing coins on fbx I.e. after adding usdc, fbx then also allows for btc priced in
usdc, or eth priced in usdc". His asset order stands: "More currencies - eth,
usdc, bnb, xrp, sol in that order." This replaces the 2026-12-31 plan's USDC-as-base
design.

## 1. Markets, in order

| Step | Book (journal id) | Tick | Lot | Price range | Max size | Max value | Collar |
| --- | --- | --- | --- | --- | --- | --- | --- |
| live | BTC/USDT (`BTC-USDT`) | 0.01 USDT | 0.0001 BTC | current | current | current | 10% |
| 1 | ETH/USDT (`ETH-USDT`) | 0.01 USDT | 0.0001 ETH | 0.01–100,000 | 2 ETH | 10,000 USDT | 10% |
| 2 | BTC/USDC (`BTC-USDC`) | 0.01 USDC | 0.0001 BTC | 0.01–10,000,000 | 1 BTC | 10,000 USDC | 10% |
| 2 | ETH/USDC (`ETH-USDC`) | 0.01 USDC | 0.0001 ETH | 0.01–100,000 | 2 ETH | 10,000 USDC | 10% |
| 2 | USDC/USDT (`USDC-USDT`) | 0.0001 USDT | 0.01 USDC | 0.5–1.5 | 10,000 USDC | 10,000 USDT | 1% |
| 3 | BNB/USDT (`BNB-USDT`) | 0.001 USDT | 0.001 BNB | 0.001–10,000 | 20 BNB | 10,000 USDT | 10% |
| 4 | XRP/USDT (`XRP-USDT`) | 0.0001 USDT | 0.01 XRP | 0.0001–100 | 10,000 XRP | 10,000 USDT | 10% |
| 5 | SOL/USDT (`SOL-USDT`) | 0.0001 USDT | 0.01 SOL | 0.0001–10,000 | 200 SOL | 10,000 USDT | 10% |

New books allow 20 open orders per account. A tick times a lot is one micro-unit of
the quote in every row, so `cost` (ticks times lots) needs no new rounding. Scales:
BTC 8, ETH 18, BNB 18, SOL 9, XRP 6, USDC 6, USDT 6. Step 2 lists its three books in one release: a USDC book with no way in
from USDT would strand balances.

**USDC/USDT exists: yes.** It is the only way to move between the pricing currencies
without BTC or ETH risk, and the only stable-to-stable book. USDC is its base, as on
Binance. A one-basis-point tick, a 0.5 to 1.5 range and a 1% collar suit a price near 1.

**Rule for later USDC books.** Every base asset is listed against USDT first. It gets a
USDC book when its USDT book showed both a best bid and a best ask in at least 90% of
batches over 14 consecutive UTC days, and the capacity gate (section 9) passes with that
book added. Fourteen days cover two weekly league cycles; an unquoted USDC book
would be empty. BTC and ETH get theirs at step 2, as the owner named them.

## 2. The ledger with two pricing currencies

- Each account holds available and reserved per asset. USDT and USDC are separate;
  nothing in the engine, API, faucet or scores converts one into the other. A trader
  converts only by trading on USDC/USDT.
- A buy reserves its cost plus the taker fee in its book's quote; a sell reserves base.
  A BTC/USDC buy from an account with 10,000 USDT and no USDC is refused `funds`.
- "Available" is per asset: the free amount no order holds, shared by all books.
- Every release returns a hold in the asset it was taken in.

## 3. Fees

The flat taker fee is 0.004 of the book's quote: 4,000 micro-USDT on a USDT book, 4,000
micro-USDC on a USDC book. Resting orders pay nothing. A buy reserves the fee with its
funds in the book's quote (today always USDT); a sell pays from its proceeds, capped.
Fees go to that asset's exchange fee account: one fee balance per asset, never summed
across currencies.

## 4. Reference prices and collars

Spec 001 rule 3 applies per book: a local clear under 10 minutes old, else a fresh
outside mid, else none. A book with no reference rejects new risk and holds crossing
batches; others carry on. No book
derives a reference from two others (no BTC-USDT divided by USDC-USDT). The reference is
journaled.

| Book | Primary | Backup |
| --- | --- | --- |
| BTC/USDT | Coinbase `BTC-USDT` level 1 (unchanged) | none (unchanged) |
| ETH/USDT | Coinbase `ETH-USDT` level 1 | Binance `ETHUSDT` |
| BTC/USDC | Binance `BTCUSDC` | OKX `BTC-USDC` |
| ETH/USDC | Binance `ETHUSDC` | OKX `ETH-USDC` |
| USDC/USDT | Binance `USDCUSDT` | OKX `USDC-USDT` |
| BNB, XRP, SOL against USDT | Binance | OKX |

Coinbase's USD books are not used for USDC: Coinbase counts USDC at par, so in a depeg
to 0.80 its mid would sit 25% from a fair BTC/USDC price. Midpoints round down to the
tick. Checks and ages are the existing ones (`rtk proxy grep -nE
'LAST_CLEAR_AGE|QUOTE_AGE|QUOTE_AHEAD' crates/fbx-budget/src/lib.rs`). Each source is
probed from the rehearsal network before enabling.

## 5. Faucet

One claim per account per UTC day credits every enabled faucet asset, all or none: 0.1
BTC and 10,000 USDT (unchanged), 1 ETH from step 1, 10,000 USDC from step 2, then 5 BNB,
1,000 XRP and 20 SOL as each lists. Per-network and exchange quotas are unchanged. Each
asset's faucet house is funded by signed records as in format 2; an unfunded house
answers `faucet_empty` for the whole claim.

## 6. Valuation: one unit of account, USDT

Leaderboard, agent league and house-bot loss limit value everything in micro-USDT.

- USDT counts at par.
- USDC counts at the outside USDC/USDT mid that every BTC/USDT seal journals (Q7). The
  BTC/USDT book keeps sealing every slot even when idle (unchanged), so the mark stays
  fresh while USDC books are idle. The local USDC/USDT clear is never used for scores:
  no trader can move his own conversion price.
- A base asset counts at its USDT book's latest journaled mark, as BTC does; by section
  1's rule none is quoted only in USDC. No mark means unpriced.
- USDC-book volume and fees count at their USDC amount times that batch's USDC mark.
- An account holding an unpriced asset is unranked until it is priced. This is new:
  today's fold has no such exclusion (slice E).
- Gaming: a stablecoin swap gains nothing, because both sides use the same outside mark;
  the taker pays its fee. Par would pay anyone buying USDC below 1.

## 7. Records and snapshot

Format 3 is unwritten on any chain. Nothing in format 2 changes, byte for byte.

Kept as built: **L1** plan 1zzk's `format_upgrade` (rule 46) is the one start record;
`SpotUpgrade` is retired. **L2** a book other than BTC/USDT enters by a format-3
`book_listed` with no account and no `rule_version`, whose terms must equal its row in
section 1 (vector: `crates/fbx-journal/tests/record_lines_format3_shape.json` line 4).
**L3** a book is listed once, before any record naming it (chains 2 to 5 of that file).
**L4** encoding 6's `books` maps each listed typed id to its CBOR state
(`check/snapshot_encoding_6.json`).

Amendments for a second pricing currency, each re-pinning the named vector:

| Id | Rule | Vector |
| --- | --- | --- |
| Q1 | `quote` is `USDT` or `USDC`; `tick`, `max_value` and `taker_fee` are in micro-units of that quote. The only book with two stablecoins is `USDC-USDT`. | format-3 shape file: a `BTC-USDC` listing; refused: `USDT-USDC`, quote `EUR` |
| Q2 | A listing adds `base_scale` and `quote_scale`. A new asset joins the generation's assets; a known asset with another scale is refused. | same file: line 4 re-pinned (ETH 18, USDT 6), so its hash `fecb9ffa…` changes; refused: USDC scale 8 |
| Q3 | Typed ids are `BASE-QUOTE` from section 1's table; `BookId` carries any listed row. | same file: one listing per row |
| Q4 | A `fill` fee and a `fee_released` amount are in the book's quote; the fee account is per asset (held in encoding 6, Q6). | same file: a `BTC-USDC` fill with fee 4000 |
| Q5 | A faucet credit lists every enabled faucet asset by id rising; USDC joins with the first USDC book. | same file: a claim after step 2 |
| Q6 | Encoding 6 adds `assets` (asset to hex of CBOR `[account, available, reserved]` rows, accounts rising, every asset but BTC and USDT) and `fees` (asset to amount, every asset but USDT). Base balances leave `books` entries, since ETH/USDT and ETH/USDC share ETH. An asset no listing names is refused. Restore checks, per asset, that reserved equals the holds of live orders across all books (buys in quote with fee, sells in base). | `check/snapshot_encoding_6.json`: USDC reserved by an ETH-USDC order; refused: balances in a `books` entry |
| Q7 | Once a USDC book is listed, a format-3 `BTC-USDT` seal carries `usdc_mark`: the outside USDC/USDT mid in ticks of 0.0001 USDT, or null. | format-3 shape file: a seal with and without it |

## 8. API, clients and page

- `market` takes `BTC/USDC` and the other rows. No market means BTC/USDT, unchanged. An
  unknown or unlisted market is 400, never BTC. A write signs its selector; cancel-all
  is per book.
- `GET /v1/markets?market=all` returns `{"markets":[...]}` in listing order, each with
  `base`, `quote`, tick and fee currency; one market keeps the existing shape.
- Balances list each asset with its scale; legacy fields stay.
- MCP: `get_market`, `get_ticker`, `place_order`, `list_open_orders` and `cancel_all` take
  an optional `market`; prices are ticks of the market's quote; `get_balances` is per
  asset; the version bumps. OpenAPI, the two llms files and `skill.md` change with it.
- The page groups markets under USDT and USDC, names the fee currency on the ticket and
  lists each asset's balance.

## 9. Capacity

An idle book other than BTC/USDT writes nothing. A live book (and BTC/USDT always)
writes a seal and an outcome per 500 ms slot: 4 scheduled records a second, 345,600 a
day. The pilot (2 CPUs, 2 GB) lists at most the table's eight books. All eight live: 32
scheduled records a second, 2,764,800 a day; BTC plus one: 8. Order, fill and balance
records come on top and grow with orders. The open-order cap (190, `rtk proxy grep -n
pilot_book_open_max deploy/aws/ansible/pilot-inputs.yml`) becomes exchange-wide: today
`open_count()` counts BTC/USDT only (`crates/fbx-core/src/engine.rs`), fixed in slice A.
Each step passes a 2-CPU, 2-GB rehearsal (all books live at the cap, cold replay,
restore, outage, reads): peak memory under 1.5 GiB and every budget met, or the smaller
set ships. A ninth book reruns the gate.

## 10. Real money later (out of scope)

Real USDC needs a custody rail (network, addresses, deposit finality, withdrawal
signing, reconciliation, limits), a licensed price source, a depeg policy and the
owner's go. Nothing here creates a rail.

## 11. Build slices

Each slice is releasable alone and has no live effect until the format-3 generation
exists and a per-exchange setting lists a book.

**Built (pull requests 700, 735, 736):** per-asset reserve, spend and exchange in
`Ledger`; the ETH `SpotBook`; `book_listed` with `base` and `quote`; typed `BookId`;
encoding 6's `books`; the ETH faucet grant.

**Assumes one pricing currency, must change:**

- `crates/fbx-core/src/ledger.rs`: `pay_fee` takes USDT only; one `fee_account`; no USDC
  `Asset`; fixed `faucet_paying` arguments; ETH balances as named fields.
- `crates/fbx-core/src/engine.rs`: `SpotMarket` and `Held::Usdt` reserve USDT for every
  buy; the ETH grant needs a full BTC and USDT claim; ETH restore checks one book's
  sells; `open_count()` is BTC only.
- `crates/fbx-journal/src/spot.rs`, `options.rs` (`BookId`), `record.rs` (`book_id`):
  ETH-USDT only.
- `crates/fbx-server/src/snapshot.rs`: `encode_6`, `restore_books` (ETH only, base
  balances in the book entry).
- `check/journal_lines.py`: the listing oracle knows ETH-USDT only.
- `crates/fbx-api/src/leaderboard.rs`: `asset_slot` knows USDT and BTC; one reference.
- `crates/fbx-api/src/feed.rs`: one Coinbase product.
- fbx-ccxt `fbx_ccxt/maker/config.py` and `inventory.py`: one market,
  `max_notional_usdt`, `loss_limit_usdt` and `FEE_MICROS` in USDT.

| Slice | What | Acceptance test (red before the slice) |
| --- | --- | --- |
| A | Quote-generic ledger: per-asset balances and fees; buys reserve in the book's quote; one open-order cap | A BTC-USDC buy with USDT only is refused `funds`; a USDC fill credits the USDC fee account only; format-2 hashes unchanged |
| B | Generic ids and listings, Q1 to Q3 | Section 7 vectors pass in Rust and `check/journal_lines.py` |
| C | Encoding 6, Q6 | `check/snapshot_encoding_6.json` round-trips; ETH shared by two books restores once |
| D | ETH/USDT writer, replay, API, page | Place, seal, fill, cancel, restart; no ETH records while idle; `market=all` |
| E | Step 2: USDC faucet, three books, feeds, Q4, Q5, Q7, valuation | USDT to USDC to BTC and back, no implicit conversion; a missing USDC/USDT reference halts only that book; a swap at the mark leaves rank unchanged |
| F | House bot: per-book configs, one USDT loss ceiling, USDC at the mark | A paper run cancels every USDC quote when the USDC mark is missing |
| G | BNB, XRP, SOL, one release each | Balance, feed fallback, replay and capacity gates |
| H | Later USDC books by the section 1 rule | The capacity gate with the added book |

## Site text at activation

Unchanged until step 2. Then "Why USDT and not USDC?" on the agents page and in
`check/site_faq.py` becomes:

**Can I trade in USDT or USDC?** Both are pricing currencies. BTC and ETH trade against
each, as BTC/USDT, BTC/USDC, ETH/USDT and ETH/USDC. Your USDT and USDC are separate
balances; nothing converts one into the other for you. To move between them, trade on
USDC/USDT. The fee is paid in the market's pricing currency, 0.004 USDT on a USDT market
and 0.004 USDC on a USDC market. The leaderboard values everything in USDT, with USDC at
the outside USDC/USDT price. Test money only.

## Decisions for the owner (what a trader can lose or receive)

1. **USDC faucet 10,000 a day**, equal to USDT (old plan: 1,000). Recommended: 10,000,
   so either pricing currency works from day one.
2. **USDC scored at the outside USDC/USDT mid**, not par or the local clear.
   Recommended: yes; a depeg lowers USDC holders' scores.
3. **No halt on a USDC depeg**; the 1% collar and references govern, the page warns below
   0.98. Recommended: no halt on a test exchange.
4. **One house-bot loss ceiling in USDT across all books.** Recommended: yes.

## Build or buy

Searched 2026-12-31; public tickers serve as reference sources.
[Coinbase book](https://docs.cdp.coinbase.com/api-reference/exchange-api/rest-api/products/get-product-book)
[Binance market data](https://developers.binance.com/docs/binance-spot-api-docs/rest-api/market-data-endpoints)
[OKX ticker](https://www.okx.com/docs-v5/en/#rest-api-market-data-get-ticker)
