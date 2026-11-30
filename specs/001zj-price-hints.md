# Plan 1zj: the order form shows the reference price, the prices accepted now and the balance

Status: draft plan, 2026-11-29; Codex round 1 changes sections 4.1, 4.2, 5 and 6. Risk tier B: one read-only addition to a public route and the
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
| `reference` | `{price, time}`: the public reference price (section 4.1): spec 1 rule 3 (`reference` in `crates/fbx-api/src/reference.rs`) applied to the newest clear whose outcome is public, else the feed quote; in USDT per BTC as a decimal string, and the time it is from (that clear's time, or the feed quote's own time) as RFC 3339 UTC with 6 decimal places; `null` when there is none |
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

### 4.1 Only public state is served (spec 1 rule 13; Codex round 1, finding 1)

A clearing price is public only once its outcome is: spec 1 says replies and public outcome
data wait for the bucket copy (Records 3, rule 13), and record format 2 makes an outcome public
by its segment's `segment_confirmed` (format 2 section 2; `Writer::published` serves exactly
those). The writer's `last_clear` moves when the outcome commits, before either, so the first
build let an unsigned caller read a clearing price that rule 13 still withheld (with the
archive paused, for as long as it stays paused).

The served band now comes from `Service::public_reference_at`: rule 3 (`reference_at`) applied
to the newest clear whose outcome is public, else the feed quote (an outside price, public by
its nature; rule 3 lets the reference fall back to it). An outcome at position `p` is public
when the bucket has acknowledged `p` (`Writer::acknowledged`) and no outcome at or before `p`
waits for a confirmation (`Writer::confirmed().1` is none or after `p`; it is always none under
format 1, where the bucket copy alone makes it public). The service keeps each clear with its
outcome's position (`Settled::outcome`) in a short queue, pruned to the newest public one at
each new clear. The public routes that
serve outcomes (spec 1 part 2 `batches` and `trades`) are not built yet; when they are, they use
the same gate, and the band follows them.

**After a restart** (Codex round 2, finding 1) the start rebuilds that queue from the journal,
so `/v1/markets` serves exactly what it would have served without the restart. The first build
seeded it with the writer's `last_clear` alone, tagged with the journal's head: with that clear
still unconfirmed at the restart, an older public clear inside rule 3's window was lost and the
feed was served; with it public but later records not yet in the bucket, the head hid it.
`Writer::recent_clears` reads the outcome records from the journal's tail, newest first, one
bounded `newest_of_kind` statement each after a lease check, each clear with its own outcome
position and the outcome record's time, down to the newest clear that is public (the same
`public` gate) or the first outcome 10 minutes (`LAST_CLEAR_AGE`, rule 3) or more older than the
newest outcome: rule 3 never uses a clear that old, since the start is no earlier than the
newest outcome. The read is bounded by the window, not the journal's length: at most the
outcomes in 10 minutes plus one, 600 s / 0.5 s + 1 = 1,201 statements at the fastest seal
interval (`MIN_SEAL_INTERVAL`, rule 1; `grep -n 'MIN_SEAL_INTERVAL\|LAST_CLEAR_AGE'
crates/fbx-budget/src/lib.rs`), and usually one: the newest clear is public at most starts. The
start reads only the journal's tail (plan 1j), and `START_BOUND` stays 60 s.

Consequence, stated on the page: in the gap between an outcome's commit and its confirmation,
the engine enforces the band of the new clear while `/v1/markets` still serves the last public
one. The page therefore words every band line "as last published" (section 5), treats its own
check as a warning, never a block (section 5), and the server stays the authority. The
engine's rule does not change.

### 4.2 Never cached (Codex round 1, finding 4)

Every `/v1/markets` answer, a refusal included, carries `Cache-Control: no-store`, signed or
not. Before, only an answer to a request with a cookie or an API key did (`no_store` in
`http.rs`), so a shared cache could keep an old band and serve it as current. The route stays
public: the owner decided on 2026-11-29 that all public data is available without a sign-in.

## 5. The page

On the Trading screen, next to the order form, a price panel (`aria-label` as named; no label
holds "price", "size" or "side", so the form's own fields keep one label each):

| Line | Words |
| --- | --- |
| `Reference` | "Reference price: 100000.00 USDT, from 07:01:02 UTC, as last published." or, with none, "Reference price: none published; the exchange refuses orders while it has none." |
| `Accepted now` | for a sell: "Lowest sell price accepted at the last published reference: 90000.00 USDT."; for a buy: "Highest buy price accepted at the last published reference: 110000.00 USDT."; with no reference: "No accepted prices are published." |
| `Available to spend` | for a buy: "Available: 9989.996000 USDT. At 95000.00 USDT you can buy at most 0.1051 BTC." (the most lots, below); with no valid price typed: "Available: 9989.996000 USDT. Type a price to see the most you can buy."; for a sell at a typed price: "Available: 0.10010000 BTC. At 95000.00 USDT you can sell at most 0.1001 BTC."; for a sell with no price typed: "Available: 0.10010000 BTC. You can sell at most 0.1001 BTC." when the market has no value limit, else "Available: 0.10010000 BTC. Type a price to see the most you can sell."; a typed price outside the market's price limits: "Available: …. 200000000.00 USDT is outside the market's allowed range, 0.01 to 100000000.00 USDT." |
| `Order note` | a buy below `sell_min`: "No sell can match this price now: the lowest sell price accepted at the last published reference is 90000.00 USDT."; a sell above `buy_max`: "No buy can match this price now: the highest buy price accepted at the last published reference is 110000.00 USDT."; otherwise empty |

"As last published": `/v1/markets` serves only public state (section 4.1), so in a clear's
confirmation gap the engine may enforce a newer band than the page shows. Every band sentence
names the last published reference, and nothing the page computes blocks an order.

**The most lots** (Codex round 1, finding 3) is the least of every limit the engine
applies to a place, in exact `BigInt` integers: the balance (a buy:
`⌊(usdt_available − taker fee) / price⌋`; a sell: `⌊btc_available / 10,000⌋` satoshis per lot),
`max_lots`, and the value limit `⌊limits.cost.max × 10⁶ / price⌋` (the engine's `max_value`:
`price × lots`, in micro-USDT, `ValueTooLarge` above it; no limit when `cost.max` is null). A
price below `limits.price.min` or above `limits.price.max` (the engine's `PriceRange`) has no
most lots: the line names the range instead.

The panel follows the side, price and size as they are typed. The page reads `GET /v1/markets` in
each refresh beside the balance (no more often than today's reads); a markets read that is not 200
leaves the panel saying "Prices not current." and changes nothing else, a network error
included. A balance read that fails drops the page's balance: the panel leaves the balance line
empty and the page sends with no funds check, so an old balance never stops an order.

**Before sending** (after the existing amount checks, in the engine's order: price range, value,
band, then funds), the page **warns** and offers a second action (Codex round 1, finding
2); it sends nothing until the trader chooses:

- a price outside the limits: "not sent yet: the price is outside the market's allowed range,
  0.01 to 100000000.00 USDT. Send anyway to let the exchange decide.";
- a size over the value limit: "not sent yet: the order's value (price times size) is above the
  market's limit; at 100000.00 USDT the most is 0.0005 BTC. Send anyway to let the exchange
  decide.";
- a sell below `sell_min`: "not sent yet: the price is too far from the reference; the lowest
  sell price accepted at the last published reference is 90000.00 USDT. Send anyway to let the
  exchange decide." (a buy above `buy_max` the same, with the highest buy price);
- a size over the balance: "not sent yet: not enough balance; you can sell at most 0.1001 BTC by
  your last balance read. Send anyway to let the exchange decide." (a buy: "at 100000.00 USDT
  you can buy at most 0.0998 BTC by your last balance read").

Beside the warning, a button "Send anyway" sends the order exactly as typed when the warning
was shown: one new client id drawn then, as for any order, with the same "wait for your last
order's answer" and "outcome unknown" handling, and only in the session that showed it. The
server's answer then shows as today: "accepted as order …", or "rejected: " with the refusal's
sentence (`collar` reads the markets again first and adds the edge, `funds` reads the balance
again and adds the most lots). Changing any field of the order form (side, price, size or time
in force) clears the warning (Codex round 2, finding 2). "Send anyway" reads the form again and
runs the pre-check again: it sends what the form shows now, and if that now warns otherwise,
it shows the new warning instead.

**Freshness.** A warning needs fresh data: the band only from a markets read under
`BALANCE_FRESH_MS` (the page's existing 10 s bound, which the withdrawal form already uses for
its balance) and the balance only from a balance read under the same bound. Older data gives
no warning and the order is sent straight away: an old read is no evidence against an order,
and the server decides. No new timing literal: the bound is the page's named constant.

**Out of date, said in words** (Codex round 2, finding 3). Once the last good markets read is
older than that bound, the `Reference` line ends "Out of date since 07:01:02 UTC." (the read's
time); once the last balance read is, the `Available to spend` line and the `Balance freshness`
line under the balances say "Balances out of date since 07:01:02 UTC.". Whenever the band or the
balance cannot be used (out of date, not read, or failed), a `Pre-check` line says which:
"Pre-check not running for prices: an order is sent without it, and the exchange decides."
("for your balance", "for prices and your balance"). A fresh read clears the marks. A timer
armed at each render for the next expiry of either read re-renders the panel, so the marks
appear without a new read or a keystroke.

With no reference the page sends (the server answers `no_reference`, shown as today). A low buy
or a high sell is sent with its note: the engine accepts it by design.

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
| A6 | `markets_serves_a_clear_only_once_its_outcome_is_confirmed` (format 2): a feed mid of 100000.00; a buy and a sell at 101000.00 rest; the archive is cut; the seal clears them at 101000.00 and the outcome commits; `/v1/markets` still serves the feed's 100000.00 with its time and its band; the archive mends, the segment is confirmed, and `/v1/markets` serves 101000.00 at the outcome record's time with its band `{111100, 90900}` | the band was the writer's `last_clear`, which moves at commit |
| A7 | `markets_serves_a_clear_only_once_the_bucket_has_its_outcome` (format 1): the same, with the bucket copy as the gate | as A6 |
| A9 | `a_restart_serves_the_clear_it_served_before_format_1` / `_format_2`, at a 1-minute seal, each restart stamped by the clock as `main.rs` starts a writer: clear 1 at 101000.00 is public; under a cut archive a no-trade seal commits; after a restart (refused while the bucket lacks the inherited records) the archive mends with the clock untrusted, so under format 2 nothing is confirmed, and the first answer serves clear 1; clear 2 at 102000.00 commits under a cut; after a restart the first answer serves clear 1 under format 2 and clear 2 under format 1, then clear 2; 11 minutes later a restart serves the feed | format 2: the start seeded only `last_clear` at the journal's head, and the feed was served. Format 1 is a guard: its gate opens only once the bucket holds the head, so the first build was right there too |
| A10 | `the_starts_read_of_recent_clears_does_not_grow_with_the_journal`: journals with 3 and 300 outcomes older than the window and 3 inside it; `recent_clears` makes 4 traced statements on each | `recent_clears` does not exist |
| A8 | `every_markets_answer_is_no_store_without_credentials`: an unsigned `GET /v1/markets` answered 200 and, once the writer stops, 503 `stopped`; each carries exactly one `Cache-Control: no-store` | `no-store` was set only for a request with a cookie or a key |

Browser, `check/page_e2e/browser.py` stage `price_hints`, against the real stack (feed mid
100000.00, so `buy_max` 110000.00, `sell_min` 90000.00):

| Id | What the stage proves |
| --- | --- |
| P1 | the panel shows the reference and its time, read from `/v1/markets` |
| P2 | the accepted line follows the side: sell shows the lowest sell price, buy the highest buy price |
| P3 | a sell at 89999.99 and a buy at 110000.01 show the "not sent yet" band warning with a "Send anyway" button and send no `POST /v1/orders` |
| P4 | a sell of 1 BTC shows "not sent yet: not enough balance; you can sell at most … BTC by your last balance read" with "Send anyway" and sends nothing |
| P5 | after a resting buy reserves USDT, "Available" equals the page's own `USDT available` (reserves excluded) and the most it can buy is `⌊(available − fee) / price⌋` lots |
| P6 | a buy at 1.00 shows "No sell can match this price now …" and is sent and accepted; a sell at 120000.00 shows "No buy can match this price now …" and is sent and accepted |
| P7 | with a markets answer altered to a stale too-wide band, a sell at 89999.99 is sent with no warning, refused `collar` by the server, and shown with the fresh edge |
| P8 | a markets answer with no reference shows the "none published" and "No accepted prices are published" lines |
| P9 | `send_anyway_lets_the_server_accept`: with a markets answer altered to a stale too-narrow band (`sell_min` 99000.00), a sell at 95000.00 warns; "Send anyway" sends it once, unchanged, and the server accepts it ("accepted as order") |
| P10 | `send_anyway_shows_the_servers_refusal`: with the real band, a sell at 89999.99 warns; "Send anyway" sends it once and the page shows "rejected: the price is too far from the reference; the lowest sell price accepted at the last published reference is 90000.00 USDT" |
| P11 | `the_most_lots_keeps_to_the_value_limit_on_both_sides`: with `limits.cost.max` altered to 50 USDT, at 100000.00 the panel says at most 0.0005 BTC for a buy and for a sell; 0.0005 BTC is sent with no warning and 0.0006 BTC warns `value_too_large`'s sentence, each side |
| P12 | `a_price_outside_the_limits_warns_with_the_range`: with `limits.price` altered to 1000.00 to 200000.00, a buy at 999.99 names the range in the panel and warns with it; 1000.00 does not |
| P13 | `a_failed_balance_read_stops_no_order`: with `/v1/balance` answering 500, the balance line empties and a sell of 1 BTC is sent with no funds warning (the server refuses `funds`) |
| P15 | `an_edit_to_time_in_force_clears_the_warning`: a warned sell, then IOC chosen: the warning and "Send anyway" go and nothing is sent; placed again it warns, and "Send anyway" sends `ioc` |
| P16 | `send_anyway_sends_what_the_form_shows`: a warned sell, then time in force set to IOC with no input event; "Send anyway" sends `ioc` |
| P17 | `old_reads_are_said_out_of_date`: with `/v1/markets` and `/v1/balance` held off, after `BALANCE_FRESH_MS` the panel and the balances say "out of date since" and the `Pre-check` line says it is not running; a fresh read clears both |
| P18 | `a_page_start_reads_markets_once`: after a reload, `/v1/markets` is read once before the start's first history read (the start's read is the price panel's; the funds stage's start budget of 11 reads depends on it) |
| P14 | `a_markets_network_error_says_prices_not_current`: with `/v1/markets` aborted, the panel says "Prices not current." and a sell at 89999.99 is sent with no band warning (the server refuses `collar`) |

`lost_places` keeps its "lost place rejected for funds" case: the page now refuses that 0.2 BTC
buy itself (proved there first, with no request), so the case shows the server's own refusal
with the page's balance read altered to a larger one (the server is the authority).

`price_hints` cancels every order it rests; it ends by resting again the three buys
`lost_places` left (95000.00, 94000.00, 93000.00), which the `csrf` stage cancels (the full run
at 36bf5868 failed there).

`python3 -I check/page_e2e.py order-check` runs the main stack with only the main flow, the
refusals, the lost places and `price_hints`; the full run (CI) runs them all.

Wrong builds (each must turn a check red; output in
`~/claude/fbx-next/design-review-2026-11-18/price-hints-wrong-builds.txt`): the range shown for
the wrong side (P2), a pre-check that lets a too-low sell through (P3), and an available balance
that adds the reserved funds (P5); Codex round 1: a "Send anyway" that sends nothing (P9), a most
lots without the value limit (P11). Round 2 wrong builds: "Send anyway" sending the fields kept when the warning showed (P16) and
no freshness timer (P17); the page of 36bf5868 is red at P15. The late balance read after a
sign-out (a funds refusal's read answered once the session has ended) has no browser check:
holding it is practical (the stage harness's `__holdKind` holds a fetch's answer across a
sign-out, as `stale_session` does), but `request` (`app.js`) already drops every answer whose
session has ended before the caller sees it, so such a check is green with and without this
plan's own guard in `orderRefusal`; no build of this plan makes it red, so it is not built.

## 7. Out of scope

A visual redesign; the engine's one-sided band (finding 1's design question, for the owner);
best bid and ask, last trades and the next seal (spec 1h phase 3, spec 1r).

## Verify

| What | Command | Expected |
| --- | --- | --- |
| A1-A4, A6-A8 | `cargo test -p fbx-api --locked --test http markets_ the_prices_markets every_markets_answer && cargo test -p fbx-api --locked --test reference` (with the test env) | exit 0 |
| P1-P14 | `python3 -I check/page_e2e.py order-check` | every line `PASS` |
