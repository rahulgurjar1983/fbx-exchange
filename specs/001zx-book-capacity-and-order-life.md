# Plan 1zx: book capacity, order life and a two-sided price band

Status: plan, 2026-12-10. Nothing here is built. Class A: matching, journal and records. It builds
on plan 1zu (PR #350, `specs/001zu-bounded-outcome-size.md` on branch `fix/295-bound-outcome-size`),
which caps the book at 10,000 open orders and refuses the next order `book_full`. Facts about code
are measured on `origin/main` e9b833cf and the PR #350 head 7b29d837. The owner agreed the
direction on 2026-12-10: displace instead of refuse, a two-sided band, an order life, and tiered
per-account caps. Fees or bonds on resting orders and room reserved for the operator's bot are not
chosen.

## 0. Facts from the code

| Fact | Where |
| --- | --- |
| Every open order is sealed into every batch; an order from an earlier batch is resting (passive) | `seal`, `crates/fbx-core/src/engine.rs:788-822` |
| A seal needs no sealed batch and no queued request, so at a seal no order is sealed and none has a queued request | `engine.rs:789-798` |
| An unsealed order is cancelled at once; a sealed one's cancel is queued until the outcome | `engine.rs:688-706` |
| Only two lives exist: GTC rests until filled or cancelled; IOC takes part in one clear and then expires | `engine.rs:57-62`, IOC expiry `engine.rs:947-958` |
| The band is one-sided: a buy above `r × (1 + c)` and a sell below `r × (1 − c)` are refused `collar`; nothing bounds a buy below or a sell above | `outside_collar`, `engine.rs:1391-1414`; `c` = 10% (`Collar::TEN_PERCENT`) |
| The same collar holds a batch whose clearing price is further than `c` from the reference | `clear`, `crates/fbx-core/src/outcome.rs` (`exceeded`) |
| The reference is the last clear if under 10 minutes old, else the outside feed's mid if under 10 s old, else none (issue #294) | `crates/fbx-api/src/reference.rs:26-41`; `LAST_CLEAR_AGE`, `crates/fbx-budget/src/lib.rs:23` |
| Each accepted order and each seal journal the reference they used | `order_accepted.reference`, `seal.reference` (`crates/fbx-journal/src/kinds.rs:141-171`, `record.rs:113-121`) |
| A buy holds `price × lots` micro-USDT plus the 4,000 micro-USDT taker fee until its first outcome; a sell holds `lots × 10,000` sat | `check_and_open`, `engine.rs:1171-1210`; fee release `engine.rs:940-946` |
| Tick 0.01 USDT, lot 0.0001 BTC, so 1 tick × 1 lot = 1 micro-USDT. Rule version 1 has no price floor (`min_price` 0) | `engine.rs:42-52`, `crates/fbx-core/src/types.rs` |
| `order_cancelled` has only `order` and `queued_at`; replay reads one with `queued_at: null` as the account's own cancel | `record.rs:180-186`, `crates/fbx-server/src/replay.rs:908-911` |
| `order_expired` has only `order`, written in an outcome transaction for IOC | `record.rs:231-234`, `crates/fbx-server/src/book.rs:2456-2480` |
| Replay re-runs the writer on each record and checks it writes the same records | `again` and `same`, `replay.rs:201-231`, `:708-816` |
| PR #350's `book_full` check is in `Writer::handle`, which replay never calls; it writes nothing | PR #350 `crates/fbx-server/src/writer.rs` (`book_open_max`) |
| A per-account cap already exists and is journaled on format 2 (`markets.max_open`, 1 to 200), but on rule version 1 it is the constant 200 | `crates/fbx-journal/src/custody.rs:159-199`, `crates/fbx-server/src/ledgers.rs:2574-2584` |
| Enrolment exists only on pilot-rules (mainnet and rehearsal) journals; the faucet does not run on them | `ledgers.rs:1190-1198`, `:1521-1532`; `book.rs:2017-2019` |
| The pilot runs rule version 1 with no market limits: `max_lots` 10,000,000, `limits_next` null, `rails` [], `max_open_orders` 200, `seal_interval_ms` 500 | `curl -s https://pilot.fbatchex.com/v1/markets` (2026-12-09 20:02Z) |
| Sign-up: 5 per address unit (IPv4 or IPv6 /64) an hour, 20 per /48 an hour, 200 a day for the whole exchange. Faucet: 500 claims a day for the exchange, 20 per unit a day; each claim pays 10,000 USDT and 0.1 BTC | `crates/fbx-budget/src/lib.rs:186-208`, `engine.rs:9-13` |
| Requests: 20 a second per account (`FBX_RATE`), 100 a second per address (`FBX_PEER_RATE`) | `crates/fbx-api/src/main.rs:542-568` |
| Nothing publishes depth or an indicative price before a clear: `/v1/markets` shows the reference and the band; the outcome's `curves` are written only after the clear, and no route serves them; there is no websocket | `crates/fbx-api/src/http.rs:2449-2490` (routes), `:5654-5719`; `rtk proxy grep -rn -i "curve\|depth\|indicative\|websocket" crates/fbx-api/src deploy/front/site` finds nothing |

## 1. The attacks, against main plus PR #350

| # | Script | Cost | Effect |
| --- | --- | --- | --- |
| A1 | Register 50 accounts (10 addresses × 5 an hour, or 3 IPv6 /48s × 20 an hour). Each claims the faucet once. Each places 200 GTC buys of 1 lot at 0.01 USDT, at 20 a second, so 10 s | 50 accounts, 1 hour, 50 of 500 daily faucet claims and 50 of 200 daily sign-ups. Test money held: 0.8002 USDT an account for one batch, then 0.0002 USDT. Real money: none | 10,000 orders open. Every later Place is refused `book_full`, takers included, forever: GTC never ends. A modify still works, since it is not a Place and a replace keeps the count |
| A1s | A1 with sells instead: 200 sells of 1 lot at any price above `sell_min` | 0.02 BTC of each 0.1 BTC claim | The same |
| A2 | A1 with the stopgap (a deploy cap of k open orders per account) | 10,000 / k accounts: k = 20 needs 500 accounts, 2.5 days of the whole exchange's sign-ups and one full day of the faucet | The same, later; meanwhile genuine people cannot sign up |
| A3 | A1 on a mainnet journal | Needs 50 enrolled seats; enrolment is operator-signed. Per seat: 200 micro-USDT held after one batch, under the 1 USDT deposit minimum | Not reachable in Scope O (4 seats, 800 orders). In Scope T the bound is the number of enrolled testers |
| A4 | Spoof an indicative price: place, let it show, pull before the clear | Nothing to spoof: nothing about the open batch is published | None today |
| A5 | Cancel at the last moment before a seal | Free. An unsealed order is cancelled at once up to the seal; seals fall on a fixed 500 ms grid | Only the canceller's own outside information is used; no other trader's book is visible |
| A6 | Walk the reference (#294): two own accounts cross at the collar edge; the clear becomes the reference for 10 minutes | One taker fee, 4,000 micro-USDT, a step; each step at most 10% | Moves today's band and collar for everyone |

Arithmetic: `python3 -c 'print(10000//200, 200*(1+4000), 200*10000, 10000//20, 500/200, 500/500)'`.

## 2. The design in one table

| Mechanic | Rule a tester is shown | Where it runs |
| --- | --- | --- |
| 1 Displacement | Each side holds at most 5,000 orders. When a side is over that at a seal, its worst-priced orders are cancelled `displaced` before the seal; an order that can trade in that batch is never displaced | the seal transaction, replayed |
| 2 Band | Buys and sells must both be within 10% of the reference | admission and replace, replayed |
| 3 Life | An order ends 24 hours after it was placed or last renewed; a modify to the same price and size renews it and keeps its priority | the seal transaction, replayed |
| 4 Caps | On a test journal an account may hold 20 open orders; on a pilot-rules journal the market's `max_open` (up to 200) | admission, replayed |

All four are switched on together by one journaled record (section 7), so a journal written before
it replays exactly as today.

## 3. Mechanic 1: displacement

### 3.1 Rule

The book keeps at most `SIDE_MAX` = 5,000 buys and 5,000 sells after each seal's housekeeping, so
an outcome still holds at most 10,000 curve points (plan 1zu's guarantee). The owner's words were
"the worst-priced resting order on its side". A shared 10,000 cannot do that when one side is empty:
a flood of 10,000 buys leaves a sell nothing on its side to displace. So each side gets half.

### 3.2 At admission or at the seal: the seal

| | At admission | At the seal (chosen) |
| --- | --- | --- |
| Victim sealed? | Between a seal and its outcome every resting order is sealed (`engine.rs:802-815`), so it cannot be cancelled at once; eviction would have to queue or fail | At a seal no order is sealed and none has a queued request (`engine.rs:789-798`), so every victim can be removed at once |
| Fairness | Arrival order inside a batch decides who is evicted, which a batch auction means not to matter | Every order in the batch is compared at once, as the clear does |
| Guard | Needs a guess about a book that will still change | Evaluated on the exact set about to be sealed |
| Client view | Refused or accepted at once | Accepted, then possibly `displaced` at the next seal (500 ms on the pilot) |

### 3.3 Algorithm, in the single writer, at each seal before sealing

1. Expire orders past their life (section 5). Then, for each side with more than `SIDE_MAX` orders:
2. Let `best_ask` be the lowest sell price and `best_bid` the highest buy price among all open orders.
   A buy **can trade** if its price ≥ `best_ask`; a sell can trade if its price ≤ `best_bid`.
3. Sort that side's orders worst first by: price (lowest buy, highest sell); then later priority
   batch first (orders that joined the open batch, which have no priority yet, before any resting
   order); then the account with more open orders on that side first (counted once, before any
   removal); then the higher order id (later journal position) first.
4. Remove orders from the front of that list that cannot trade, until the side holds `SIDE_MAX`.
5. If the side is still over `SIDE_MAX`, every remaining candidate can trade. Remove from the
   front anyway, until it holds `SIDE_MAX` (open question Q1).

**Why the tie-break respects time priority.** Fills go by price, then batch, then pro-rata by
account (`outcome.rs`, rules 8 and 10). So at one price an older batch has priority, and inside one
batch no order has priority over another. The second key removes newcomers before any order that
earned a batch. The third key acts only inside one batch, where there is no time priority to take
away, and it removes copies from one account before a single order from another. The last key
makes the order total, so the result never depends on map order.

**"Would trade in the next clear", exactly.** A buy at `p` below the lowest sell has `S(q) = 0` at
every `q ≤ p`, so it fills at no price, and it adds nothing to `D(q)` at any price where volume is
positive. Removing it leaves the clearing price, the volume, every fill and the improvement test
unchanged; only `curves` loses its points. The same holds for a sell above the highest buy. So
step 2 is a test the writer evaluates from two numbers, without running the clear, and every order
it lets the writer remove truly could not trade. It is conservative: it keeps some orders that
would not fill. Test: `displacing_orders_that_cannot_trade_leaves_the_outcome_unchanged` runs the
clear with and without them on random books.

**Live pre-check (no record).** A Place on a side already holding `SIDE_MAX` or more open orders is
refused `book_full` at once, writing nothing, unless its price is strictly better than that side's
worst open order. A Place on a side holding `SIDE_MAX + SIDE_HEADROOM` (250) is refused `book_full`
whatever its price. This keeps PR #350's live-only pattern, bounds memory at 10,500 orders, and
bounds a seal's displacements at 250 a side.

### 3.4 Records, holds, replay

| Item | Rule |
| --- | --- |
| Record | New kind `order_displaced {order}`, account = the order's owner, followed by the account's `balance` records as a cancel writes them. Not `order_cancelled`: replay reads that as the client's own cancel (`replay.rs:908-911`) and it carries no reason |
| Place in the journal | In the seal transaction, before the `seal` record: life ends first, then displacements by side (buys, then sells), each in step 3's order |
| Holds | As `cancel_now` (`engine.rs:1234-1238`): the remaining hold and any unspent fee reserve go back to available. The order joins `gone` as `Cancelled`, so a later cancel answers `already_cancelled` (no snapshot change for `gone`) |
| Replay | `again` takes an `order_life_ended` or `order_displaced` as the start of a seal transaction and calls `seal` with the `scheduled` time and `reference` of the first `seal` record in `rest`; `seal` redoes the housekeeping and `same` compares. A journal with no `book_rules` record never runs it |
| Snapshot restore and standby | The rules are state in the book (section 7), so a restore and a standby replaying the journal remove the same orders |
| Format gate | Yes: a new kind, its line grammar in `check/journal_lines.py` (kind list at `:57-58`), vectors, and Rust parse/print (section 9, slice 0) |

### 3.5 Can an attacker use displacement as a weapon?

| Attempt | Why it fails or what it costs |
| --- | --- |
| Evict a victim's far order cheaply and repeatedly | Only when the victim's side holds 5,000 orders priced better than the victim's. Each of those is executable by any taker before the victim's order. With caps of 20 that is 250 accounts on one side |
| Grief a market maker's outer quotes | The same: the outer quote goes only if 5,000 orders are better. They are then the best quotes, and takers trade with them first |
| Force record growth | A side starts each batch at `SIDE_MAX` or fewer and admits at most 250 more, each a Place that passed the pre-check. So displacements in a batch ≤ admitted places on that side in that batch: no amplification over place-and-cancel today |
| Self-eviction for free cancels | Cancels are already free and immediate before a seal. Housekeeping runs before the seal, so it can never pull an order out of a sealed batch |
| Steer evictions by moving the reference (A6) | Displacement ranks by price on each side, not by distance from the reference, so the reference does not choose the victim |
| Both sides full of near-price orders | Each side is trimmed on its own; orders that cross trade at the clear and leave. Only after a collar hold can more than 5,000 orders on a side cross; then step 5 applies |

**After the attack.** To deny new orders on one side the attacker must keep 5,000 orders there,
priced better than anyone else's, and every one of them is a real, fillable quote. At a cap of 20
that is 250 accounts per side, 500 for both, 2.5 days of the exchange's sign-ups.
**Residual risk:** an attacker with hundreds of free accounts can still crowd out the deep levels,
but cannot keep out any order better than his worst or stop any trade.

**Fair share when nearly full** (not chosen): displacement makes it mostly unnecessary, because a
crowd can only hold the book by quoting better than everyone. The third tie-break key is a local
fair share at one price, at no cost. Revisit only if the pilot shows one crowd holding the touch.

## 4. Mechanic 2: the two-sided band

**Rule.** Under book rules 1, a buy or a sell is refused `collar` unless its price is from
`⌈r × (10,000 − bp) / 10,000⌉` to `⌊r × (10,000 + bp) / 10,000⌋` ticks, the two numbers
`Collar::accepted` already computes, with `bp` = the collar, 1,000. Checked at place, at a replace,
and at a queued replace after an outcome, with the reference journaled in that record.

| Question | Answer |
| --- | --- |
| Width | The collar's 10%. A buy below `r(1 − c)` can fill only at a price below it, and such a batch is held, so it can never trade at that reference. Narrower would refuse orders that could trade; wider admits orders that cannot |
| Reference | The one each order journals today. This plan does not change how it is chosen; #294's fix (prefer a fresh outside mid, hold when the two disagree) stays a separate item (G19) |
| Reference moves and a resting order falls outside | Leave it. It cannot trade while outside, it is the first displaced on a full side, and its life ends it within 24 h. Cancelling on a move would let one wash clear (A6) cancel a whole side |
| No reference or an empty book | As today: every place is refused `no_reference`; the band needs no extra rule |
| Records | None new: an existing `order_rejected` with reason `collar`. Replay re-runs the check under the journal's book rules, so a journal without `book_rules` replays the one-sided check |
| Holds | None: a refused order holds nothing |
| API | `/v1/markets` `accepted` gains `buy_min` and `sell_max` beside `buy_max` and `sell_min`; the refusal text becomes "price outside the accepted range" |
| Page sentence | "Buys and sells must be priced within 10% of the reference price: from {buy_min} to {buy_max} USDT." |
| IOC, modify, kill switches, flow caps | IOC is checked the same way. A same-price modify is not checked. A halt refuses places first. Caps unaffected |

**After the attack.** The attacker's orders must sit within 10% of the reference; A1 still needs 50
accounts. **Residual risk:** inside the band, the band adds no capacity protection; its value is
that orders that can never trade never enter.

## 5. Mechanic 3: order life

**Rule.** Under book rules 1 every order has `life_from`, the `time` of the record that accepted,
replaced or renewed it. At each seal, before displacement, every order with
`life_from + ORDER_LIFE ≤ seal.scheduled` ends, oldest `life_from` first, then lower order id, at
most `LIFE_ENDS_PER_SEAL` (500) a seal; the rest end at following seals.

| Question | Answer |
| --- | --- |
| Wall time or batches | Wall time from journaled values: the accepting record's `time` and the seal's `scheduled`. Replay reads both from records, so it is exact. A batch count would mean 24 h on the pilot (500 ms) but 60 days on the certification host (60,000 ms, `deploy/aws/ansible/host.yml:131`), and halts and skips would stretch it |
| `ORDER_LIFE` | 24 hours, 86,400,000,000 µs |
| Renewal | A modify to the same price and the same size. Today it is taken as `Modified` and keeps priority (`engine.rs:1258-1267`); under book rules 1 its `order_modified` also resets `life_from`. Any lower-size modify renews too; a replace makes a new order with a new life |
| Does renewal keep time priority? | Yes (recommended). Life is for abandoned orders. An active attacker renews 10,000 orders for 0.12 requests a second, so taking priority away would cost genuine makers and not him |
| Records | New kind `order_life_ended {order}` with the owner's `balance` records, before the `seal` record. Not `order_expired`, which names the IOC end in an outcome transaction |
| Journal growth | At most 10,000 orders end a day, about 2 records each: 20,000 records a day, 5.8% of the 345,600 seal and outcome records of a 500 ms day. Check: `python3 -c 'print(10000*2, 2*2*86400)'` |
| Holds | As a cancel; joins `gone` as `Expired`, so a later cancel answers `already_expired` |
| Snapshot | `life_from` per open order: a new snapshot encoding for each record format (format gate) |
| Cancel-after timer (plan 1zl X2, draft PR #260) | Independent. The timer is a seconds-scale dead-man outside the journal whose lapse is an ordinary `cancel_all`; life is a day-scale backstop inside the journal. Arming a timer does not renew an order |
| Kill switches (plan 1zt) | A market halt stops seals, so no order ends during a halt; the first seal after the resume ends the overdue ones, 500 a seal |
| IOC | Never reaches its life |
| API | `/v1/markets` gains `order_life_s` 86400; each open order gains `ends_at`; history shows `expired` with `why: "life"` |
| Page sentence | "An order ends 24 hours after you place or last renew it. To keep it, renew it: change it to the same price and size. Renewing keeps its place in the queue." |

**After the attack.** Abandoned GTC orders leave within 24 h plus at most 20 seals. A1 must renew
10,000 orders a day, 0.12 requests a second. **Residual risk:** life clears forgotten orders but
costs an active attacker almost nothing.

## 6. Mechanic 4: tiered per-account caps

**Rule.** Under book rules 1 on a test journal, an account may hold `TEST_MAX_OPEN` = 20 open
orders. On a pilot-rules journal the cap stays the market's `max_open` (1 to 200).

| Question | Answer |
| --- | --- |
| Which accounts are "faucet-funded" | In code, the tier is the journal, not the account: enrolment exists only on pilot-rules journals, and the faucet never runs on them (`ledgers.rs:1190-1198`, `book.rs:2017-2019`). So every account on a test journal gets 20, and every trading account on a mainnet journal is enrolled |
| The operator's bot | Quotes two levels a side, 4 orders (real-money plan 2b), inside 20; no special room |
| Records | None new: `order_rejected` reason `too_many_open`, replayed with the cap from the book rules |
| API | `/v1/markets` `max_open_orders` shows 20 on a test journal |
| Page sentence | "Each test account may have at most 20 open orders." |

**After the attack.** A1 needs 500 accounts: 2.5 days of the exchange's 200 sign-ups a day and a
full day of its 500 faucet claims. **Residual risk:** free sign-up is the root; caps multiply the
attacker's accounts by ten, they do not stop him, and his sign-ups crowd out genuine ones.

## 7. Switching on, replay and the format gate

| Item | Rule |
| --- | --- |
| New kind `book_rules {version: 1}`, `account: null` | Turns on all four mechanics from the next seal; one-way; a second one is refused |
| Who writes it on a test journal (format 1 or 2) | The writer, once, at start, when its deploy setting `FBX_BOOK_RULES=1` is set and the journal has none. A later start without the setting still applies it, because it is in the journal |
| On a pilot-rules journal | In the launch, before the first seal: the launch renderer of G5 writes it. A mainnet journal can never gain a kind later (plan 1zr section 2), so this lands before G5 |
| State | `book_rules` and each order's `life_from` are book state in both snapshot encodings (new encoding numbers after `SNAPSHOT_FORMATS` 1..=3 and `SNAPSHOT_FORMAT_2` 4, `kinds.rs:69-73`) |
| Old journals | No `book_rules` record: replay runs today's code paths; the live pilot journal (about 3.7 million records) replays unchanged. Test: `a_journal_without_book_rules_replays_unchanged` |
| Old binaries | Cannot read a journal with the new kinds; roll forward only, as for every format change |
| `book_full` (PR #350) | Under book rules 1 it becomes section 3.3's per-side live pre-check. Without book rules it stays as #350 built it |

## 8. Neighbouring exploits

| Exploit | Today | Other venues | Recommendation |
| --- | --- | --- | --- |
| Spoofing an indicative price | Nothing about the open batch is published; `curves` exist only in the outcome record, written after the clear, and no route serves them | Xetra and Cboe's Periodic Auctions Book publish an indicative price during the call and end the call at a random time to blunt manipulation | Keep publishing nothing before a clear. If an indicative price is ever published, add a random seal end and a minimum resting time in the same plan |
| Last-moment cancels | Any unsealed order is cancelled at once until the seal; the seal grid is fixed and public (`seal_interval_ms`) | NYSE takes no cancel of MOC/LOC orders after 3:58 p.m.; Xetra and Cboe randomise the end | No change. With nothing displayed, a late cancel uses only the canceller's own outside information, which is how makers avoid stale quotes. Revisit with any indicative price |
| Depth leak from displacement | A `displaced` notice tells its owner that 5,000 better orders were on its side | - | Accept, and publish the same thing to everyone: `/v1/markets` `book` gains `side_max`, and per side `full` and `keep_price` (the worst price kept at the last seal) |

## 9. Build versus buy

Searched 2026-12-10. No library does this; it is engine logic. What venues do:

| Venue | Rule | Source |
| --- | --- | --- |
| Binance | `PERCENT_PRICE_BY_SIDE` bounds buys and sells each above and below a weighted average price; `MAX_NUM_ORDERS` per account per symbol; `EXCHANGE_MAX_NUM_ORDERS` per account; `NOTIONAL` bounds price × quantity | https://developers.binance.com/docs/binance-spot-api-docs/filters |
| Kraken | Open orders per pair by tier: 60, 80, 225; a rate counter where a cancel costs 8 and a placement 1, with a penalty that falls as the order ages | https://docs.kraken.com/api/docs/guides/spot-ratelimits/ , https://support.kraken.com/hc/en-us/articles/360045239571 |
| CME | Price banding rejects buys above and sells below a reference ± a fixed band (one-sided, like today's code); the Messaging Efficiency Program scores message use | https://www.cmegroup.com/education/courses/introduction-to-futures/price-limits-price-banding.html , https://cmegroup.com/globex/trade-on-cme-globex/messaging-efficiency-program.html |
| Eurex | Excessive System Usage fee on transactions above daily limits per participant and product | https://www.eurex.com/ex-en/rules-regs/regulations/excessive-system-usage-fee |
| Cboe Europe PAB | Random call end within 100 ms; indicative price and volume published during the call | https://www.cboe.com/europe/equities/trading/periodic_auctions_book/ |
| Xetra | Random end of the call phase; indicative price shown, book partly closed | https://cashmarket.deutsche-boerse.com/cash-en/trading/Xetra/continuous-trading-with-auctions |
| NYSE | No cancels of MOC/LOC orders after 3:58 p.m. | https://www.nyse.com/publicdocs/nyse/NYSE_Auctions_Closing_Process_Fact_Sheet.pdf |

No venue found displaces resting orders by price. Displacement is hand-rolled because a hard
record-size bound and free accounts together need it; the per-account caps follow Binance and Kraken.

## 10. Slices, in build order

Each slice: plan, then failing tests in their own commit, then code. Each test fails on main.

| Slice | Class | Content | Acceptance tests, by outcome | Test pilot before real money? |
| --- | --- | --- | --- | --- |
| 0 Format gate | A | `book_rules`, `order_displaced`, `order_life_ended`; snapshot encodings with `book_rules` and `life_from`; `check/journal_lines.py`, vectors, Rust parse and print | `book_rules_is_taken_once_and_a_second_is_refused`; `order_displaced_and_order_life_ended_parse_and_print`; `a_removal_after_the_seal_record_is_refused`; `a_journal_without_book_rules_replays_unchanged` | Yes |
| 1 Switch and band | A | the start setting; `outside_collar` two-sided under book rules | `a_buy_below_the_band_is_refused_collar_under_book_rules`; `the_same_buy_is_accepted_without_book_rules`; `a_resting_order_left_outside_the_band_stays_open` | Yes |
| 2 Caps | A | `TEST_MAX_OPEN` on test journals | `the_21st_order_of_a_test_account_is_refused_too_many_open`; `a_pilot_rules_seat_keeps_max_open` | Yes |
| 3 Life | A | `life_from`, ending at the seal, renewal | `an_order_ends_at_the_first_seal_24_hours_after_it_was_placed`; `a_same_size_modify_renews_and_keeps_priority`; `at_most_500_orders_end_at_one_seal`; `a_standby_and_a_restore_end_the_same_orders` | Yes |
| 4 Displacement | A | the seal trim and the live pre-check | `a_full_side_displaces_its_worst_order_at_the_seal`; `an_order_that_can_trade_is_never_displaced`; `ties_go_newest_batch_then_largest_account_then_latest_id`; `displacing_orders_that_cannot_trade_leaves_the_outcome_unchanged`; `a_seal_with_the_most_housekeeping_commits_within_the_transaction_bound`; `a_replay_displaces_the_same_orders` | Yes |
| 5 API and page | B | `/v1/markets` fields, `ends_at`, history reasons, openapi, page sentences | `markets_shows_the_band_life_caps_and_book_state`; browser check of the four sentences | Yes |
| 6 Stopgap out | B | remove PR #350's per-account deploy setting once book rules are on | `the_writer_refuses_the_stopgap_setting_on_a_journal_with_book_rules` | Yes |

Wrong builds to try, each turning a test red: rank ties oldest first; use `order_cancelled` for a
displacement; measure life from a batch count; let a renewal lose priority; check the band only
at place and not at a queued replace; trim at admission.

**Real-money gate.** Proposed **G15b: "Book capacity under hostile load: book rules 1
(displacement, two-sided band, 24 h order life, test caps) are in the format gate and the writer
before G5, with slice 4's tests green."** Slice 0 joins the shared format gate of plans 1zr and 1zs.

**The stopgap.** It stays until slice 6. On a format-2 journal it duplicates the journaled
`max_open`; on the format-1 pilot it is the only lever until book rules are on.

## 11. Decisions for the owner

1. Band width: **10%, the same as the collar** (alternative 5%).
2. Order life: **24 hours of journaled time.**
3. Renewal keeps time priority: **yes.**
4. Test-account cap: **20.**
5. Split the 10,000 into **5,000 a side** (needed so a one-sided flood cannot block the other side).
6. Resting orders outside a moved band: **leave them** (they cannot trade; displacement and life remove them).
7. Turn book rules on for the test pilot after slice 4: **yes, by the start setting.**

## 12. Open questions and assumptions for the reviewer

| # | Question or assumption |
| --- | --- |
| Q1 | Step 5 displaces orders that can trade when more than 5,000 on one side cross, so the outcome bound wins over the guard. That needs a collar hold or one batch with over 5,000 crossing newcomers. Is refusing at admission better? |
| Q2 | A seal may now write up to 1,000 removals and their balances. Not measured against `WRITER_TRANSACTION_BOUND` (2 s) on the pilot's disk |
| Q3 | Assumed: an `order_modified` whose `lots` equal the order's passes the record grammar; the engine takes it (`engine.rs:1258`) but no vector shows one |
| Q4 | Assumed from `/v1/markets` that the pilot journal is format 1 at rule version 1; `book_rules` must then be legal in format 1, a grammar change on a live test journal |
| Q5 | The live pre-check uses state that may be stale by the seal; the seal trim is authoritative. Can a stale pre-check refuse an order the seal would have kept? (Yes, briefly; accepted) |
| Q6 | Publishing `keep_price` is a small depth leak. Is it worth it for agents? |
| Q7 | The reference stays #294's (venue clear first). The band follows a walked reference; displacement does not. Is G19's fix needed before Scope O, not only Scope T? |
| Q8 | Sign-up exhaustion (200 a day for the whole exchange) is itself a denial of service and is out of scope here |
| Q9 | Balances: assumed a removal writes the same `balance` records as a cancel, so record growth is about 2 per removal; not measured |
