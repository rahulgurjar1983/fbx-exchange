# Plan 1zj: the order form shows the reference price, the prices accepted now and the balance

Status: draft plan, 2026-11-29. Risk tier B: one read-only addition to a public route and the
page's order form; the engine's rule does not change. Source: the pilot's first real use,
`~/claude/fbx-next/pilot-guide/first-use-findings-20261129.md`, finding 1, and issue #213 item 3
("no market price shown").

## 1. What went wrong

Two testers could not trade with each other. The page showed no market or reference price. Tester
B bought 2 BTC at 1.00 USDT: accepted, because the price band refuses only a buy priced too high.
Tester A then tried to sell at 1.00, 10, 100, 1,000 and 10,000 USDT: each was refused `collar`
(the reference was about 59,460 USDT), because the band refuses a sell priced too low. A's next
sell, 1 BTC while holding 0.1 BTC, was refused `funds`. The page told neither tester the
reference, the prices it accepts, or the most they could sell.

The band (`outside_collar`, `crates/fbx-core/src/engine.rs`) refuses a buy when
`price × 10,000 > reference × (10,000 + collar basis points)` and a sell when
`price × 10,000 < reference × (10,000 − collar basis points)`. The collar is 10% (`Collar::TEN_PERCENT`,
1,000 basis points, `EngineConfig::spec1`). This plan keeps that rule.

## 2. What the API served before this plan

`GET /v1/markets` answered `market`, `tick`, `lot`, `seal_interval_ms`, `taker_fee_micros`,
`max_lots`, `book_listed`, `limits` (CCXT keys: amount, cost and price bounds),
`max_open_orders`, the `_next` pair, `watermark` and `generation` (`markets` and `markets_json`
in `crates/fbx-api/src/http.rs`). No public or signed-in route served:

- the reference price, or its time;
- the collar, or the prices it accepts now;
- the last clearing price or a best bid or ask (spec 1h phase 3 and spec 1r cover market data).

The only route that served a price was `GET /internal/v1/reference_price`, the custody service's
mutual-TLS route; it is a different price (the highest of the clear and the feed over 5 minutes,
spec 1o) and no browser can reach it.

`GET /v1/balance` already serves `usdt_available` and `btc_available`, which exclude what open
orders reserve, so the page needs nothing new for the balance.

## 3. Build or buy (searched 2026-11-29)

Exchanges publish this band in their market terms so a client can check an order before sending
it. Binance's spot `exchangeInfo` carries a `PERCENT_PRICE_BY_SIDE` filter: separate multipliers
for buys and sells, applied to a reference (an average price), and its docs tell clients to read
the values from the route rather than hard-code them
(`developers.binance.com/docs/binance-spot-api-docs/filters`). CCXT's unified market structure
has no field for a price band (its `limits.price` is a fixed range, already served). So this
plan follows Binance's pattern, the band in the market terms, and no library fits a one-route,
one-form change. The page's arithmetic stays in its existing `BigInt` amount helpers.

## 4. The API addition

`GET /v1/markets` also answers, as the service loop last published them (each turn, so at most
one step, `fbx_budget::TICK`, old):

| Field | Value |
| --- | --- |
| `reference` | `{price, time}`: the reference price the engine would use for a place now (spec 1 rule 3, `reference` in `crates/fbx-api/src/reference.rs`), in USDT per BTC as a decimal string, and the time it is from (the last clear's time, or the feed quote's own time) as RFC 3339 UTC with 6 decimal places; `null` when the exchange has none |
| `collar_percent` | the collar in force (`Engine::config().collar`) in percent, a decimal string: `"10"` |
| `accepted` | `{buy_max, sell_min}`: the highest buy price and the lowest sell price the collar accepts at that reference, decimal strings; `null` when there is no reference |

`buy_max` is `⌊reference × (10,000 + bp) / 10,000⌋` ticks and `sell_min` is
`⌈reference × (10,000 − bp) / 10,000⌉` ticks: the edges of
`outside_collar` for whole ticks. A collar over 100% has no lowest sell price (the engine
refuses every sell then), so `accepted` is `null` for it. The bounds come from a new `Collar::accepted` in
`crates/fbx-core/src/outcome.rs`; the engine's check is not changed, and test A3 proves the two
agree at each edge. Decimal strings come from the route's existing `decimal` helper (trailing
zeros trimmed, as in `limits`); no float anywhere.

The service loop publishes the reference with its time and the collar on a watch each turn, as it
publishes the market limits, and the handler reads that watch. It does not ask the service task:
`/v1/markets` answers before the service's first step (`markets_states_the_acknowledged_position_before_the_first_step`),
and a public route must not queue behind orders. A place meets the reference at its own turn, so
a band at most one step old can differ from the one a place meets; the server's refusal then
shows, as section 5 says.

`reference_at` in `reference.rs` returns the price with its time; `reference` becomes
`reference_at(..).map(|(price, _)| price)`, so the rule stays in one place.

## 5. The page

On the Trading screen, next to the order form, a price panel (`aria-label` as named; no label
holds "price", "size" or "side", so the form's own fields keep one label each):

| Line | Words |
| --- | --- |
| `Reference` | "Reference price: 100000.00 USDT, from 07:01:02 UTC." or, with none, "Reference price: none now; orders are refused until the exchange has one." |
| `Accepted now` | for a sell: "Lowest sell price accepted now: 90000.00 USDT."; for a buy: "Highest buy price accepted now: 110000.00 USDT."; with no reference: "No price is accepted now." |
| `Available to spend` | for a buy: "Available: 9989.996000 USDT. At 95000.00 USDT you can buy at most 0.1051 BTC." (`⌊(usdt_available − taker fee) / price⌋` lots, at most `max_lots`); with no valid price typed: "Available: 9989.996000 USDT. Type a price to see the most you can buy."; for a sell: "Available: 0.10010000 BTC. You can sell at most 0.1001 BTC." |
| `Order note` | a buy below `sell_min`: "No sell can match this price now: the lowest sell price accepted now is 90000.00 USDT."; a sell above `buy_max`: "No buy can match this price now: the highest buy price accepted now is 110000.00 USDT."; otherwise empty |

The panel follows the side, price and size as they are typed. The page reads `GET /v1/markets` in
each refresh beside the balance (no more often than today's reads); a markets read that is not 200
leaves the panel saying "Prices not current." and changes nothing else, a network error
included. A balance read that fails drops the page's balance: the panel leaves the balance line
empty and the page sends with no funds check, so an old balance never blocks an order.

**Before sending** (after the existing amount checks, in the engine's order: band, then funds),
the page shows, and sends nothing:

- a sell below `sell_min`: "not sent: the price is too far from the reference; the lowest sell
  price accepted now is 90000.00 USDT";
- a buy above `buy_max`: "not sent: the price is too far from the reference; the highest buy
  price accepted now is 110000.00 USDT";
- a size over the balance: "not sent: not enough balance; you can sell at most 0.1001 BTC now" or
  "not sent: not enough balance; at 100000.00 USDT you can buy at most 0.0998 BTC now".

The sentence after "not sent: " is the one a refusal shows after "rejected: ": a server `collar`
refusal reads the markets again first and shows "rejected: the price is too far from the
reference; the lowest sell price accepted now is …" with the fresh edge; `funds` shows
"rejected: not enough balance; …" the same way. The server stays the authority: a band or balance
that moved since the page's last read is refused by the server and shown so. With no reference
the page sends (the server answers `no_reference`, shown as today). A low buy or a high sell is
sent with its note: the engine accepts it by design.

The refusal sentences (`REJECTS`) do not change; `collar` and `funds` gain the edge after them
on the order form only. The history keeps the bare sentence.

## 6. Checks (each red before its code)

Rust, `crates/fbx-api/tests/http.rs` and `crates/fbx-api/tests/reference.rs`:

| Id | Test | Red before the code because |
| --- | --- | --- |
| A1 | `markets_states_the_reference_its_time_and_the_prices_accepted_now`: a feed mid of 59460.03 at a manual-clock time, read after a published service turn; the answer's `reference` is that price and time, `collar_percent` `"10"`, `accepted` `{"65406.03", "53514.03"}` (both rounded inwards) | the fields are absent |
| A2 | `markets_says_no_reference_when_the_exchange_has_none`: no quote; `reference` and `accepted` `null`, `collar_percent` `"10"` | the fields are absent |
| A3 | `the_prices_markets_accepts_now_are_the_engines_own_edges`: a buy at `buy_max` accepted and one tick above refused `collar`; a sell at `sell_min` accepted and one tick below refused `collar` | `accepted` is absent |
| A4 | `reference_at_names_the_time_its_price_is_from`: a clear under 10 minutes old gives the clear's time; otherwise a usable quote gives the quote's time; otherwise none | `reference_at` does not exist |
| A5 | `the_collars_accepted_prices_are_the_engines_own_edges` (`crates/fbx-core/tests/engine.rs`): for collars of 10%, 3.33%, 0.01%, 100% and 150% and references down to 1 tick, the engine accepts an order at each edge (`Reply::Accepted`) and refuses a tick outside; for the 150% collar `accepted` is none and the engine refuses every sell | first build: `accepted` gave a lowest sell price of 0 for a collar over 100% |

Browser, `check/page_e2e/browser.py` stage `price_hints`, against the real stack (feed mid
100000.00, so `buy_max` 110000.00, `sell_min` 90000.00):

| Id | What the stage proves |
| --- | --- |
| P1 | the panel shows the reference and its time, read from `/v1/markets` |
| P2 | the accepted line follows the side: sell shows the lowest sell price, buy the highest buy price |
| P3 | a sell at 89999.99 and a buy at 110000.01 show the "not sent" band sentence and send no `POST /v1/orders` |
| P4 | a sell of 1 BTC shows "not sent: not enough balance; you can sell at most … BTC now" and sends nothing |
| P5 | after a resting buy reserves USDT, "Available" equals the page's own `USDT available` (reserves excluded) and the most it can buy is `⌊(available − fee) / price⌋` lots |
| P6 | a buy at 1.00 shows "No sell can match this price now …" and is sent and accepted; a sell at 120000.00 shows "No buy can match this price now …" and is sent and accepted |
| P7 | with a markets answer altered to a stale band, a sell at 89999.99 is sent, refused `collar` by the server, and shown with the fresh edge |
| P8 | a markets answer with no reference shows the "none now" and "No price is accepted now" lines |

`lost_places` keeps its "lost place rejected for funds" case: the page now refuses that 0.2 BTC
buy itself (proved there first, with no request), so the case shows the server's own refusal
with the page's balance read altered to a larger one (the server is the authority).

`python3 -I check/page_e2e.py order-check` runs the main stack with only the main flow, the
refusals, the lost places and `price_hints`; the full run (CI) runs them all.

Wrong builds (each must turn a check red; output in
`~/claude/fbx-next/design-review-2026-11-18/price-hints-wrong-builds.txt`): the range shown for
the wrong side (P2), a pre-check that lets a too-low sell through (P3), and an available balance
that adds the reserved funds (P5).

## 7. Out of scope

A visual redesign; the engine's one-sided band (finding 1's design question, for the owner);
best bid and ask, last trades and the next seal (spec 1h phase 3, spec 1r).

## Verify

| What | Command | Expected |
| --- | --- | --- |
| A1-A4 | `cargo test -p fbx-api --locked --test http markets_ the_prices_markets && cargo test -p fbx-api --locked --test reference` (with the test env) | exit 0 |
| P1-P8 | `python3 -I check/page_e2e.py order-check` | every line `PASS` |
