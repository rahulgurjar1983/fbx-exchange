# Plan 1zx: book capacity, order life and a two-sided price band

Status: plan, revision 2, 2026-12-10. Nothing here is built. Class A: matching, journal and
records. Revision 1 got "REDESIGN" from the hostile review (`368-codex-terra1.txt`): displacement
and a band on a walkable reference were themselves weapons. Revision 2 drops displacement, puts
the band on the outside feed, makes order life a hard maximum, and lands every rule on a new
journal. It builds on plan 1zu (PR #350, branch `fix/295-bound-outcome-size`): at most
`BOOK_OPEN_MAX` = 10,000 open orders, refused `book_full` at live admission, nothing written.
Code facts are read on `origin/main` e9b833cf and the PR #350 head 7b29d837.

Every attack states its cost in accounts, money and time. Prices assume r = 100,000 USDT a BTC
for illustration, so one lot (0.0001 BTC) is worth 10 USDT.

## 0. Facts from the code

| Fact | Where |
| --- | --- |
| Every open order is sealed into every batch. A seal needs no sealed batch and no queued request, so at a seal no order is sealed | `seal`, `crates/fbx-core/src/engine.rs:788-822` |
| The band is one-sided: a buy above `r(1+c)` or a sell below `r(1−c)` is refused `collar`; c = 10% | `outside_collar`, `engine.rs:1391-1414` |
| The reference is the last clear while under 10 minutes old, else the feed's mid while under 10 s old and at most 1 s ahead, else none | `crates/fbx-api/src/reference.rs:25-41`; `LAST_CLEAR_AGE`, `QUOTE_AGE`, `QUOTE_AHEAD`, `crates/fbx-budget/src/lib.rs:19-23` |
| The feed is Coinbase's BTC-USDT level-1 book mid, rounded down to the tick, fetched every second | `crates/fbx-api/src/feed.rs:11-19`, `main.rs:39`, `FEED_EVERY` `lib.rs:125`; spec 1 rule 3, `specs/001-crypto-batch-demo.md:56-70` |
| `order_accepted` and `seal` journal a reference price only, not its source or time | `crates/fbx-journal/src/record.rs:113-121`, `:159-175` |
| A buy holds `price × lots` micro-USDT plus a 4,000 micro-USDT fee reserve; a sell holds `lots × 10,000` sat. Every sealed order's fee reserve is released at its first outcome | `check_and_open`, `engine.rs:1131-1232`; `release_fee`, `:940-946`, `:987-1000` |
| `release` ignores `release_fee`'s `None`, and `release_lots` returns silently if the account is missing | `engine.rs:1324-1345` |
| Changed balances are written by `balances`, which repays format-2 debt first and writes one record per changed asset, account by account, BTC before USDT | `crates/fbx-server/src/book.rs:1157-1200` |
| A same-price modify to a size no larger keeps the order and its priority; any other modify replaces it with a new order id. `Modify` is refused on a mainnet journal | `modify_now`, `engine.rs:1240-1290`; `book.rs:1929` |
| Replay re-runs the writer on each record and checks it writes the same records | `again`, `same`, `crates/fbx-server/src/replay.rs:201-231`, `:708` |
| The per-account cap is the engine's `max_open_per_account`: 200 under rule version 1, the market's `max_open` (1 to 200) under format 2's market limits | `engine.rs:45`, `:1168`; `crates/fbx-server/src/ledgers.rs:2574-2584` |
| Enrolment exists only on pilot-rules journals: pilot records are refused elsewhere. Seats are exactly `auditor`, `maker`, `retail-1`, `retail-2`. The faucet does not run on pilot-rules journals | `ledgers.rs:2110-2112`, `:1521-1532`; `crates/fbx-journal/src/custody_kinds/pilot.rs:313`; `book.rs:2017-2019` |
| Sign-up with registration open: 5 an hour per address unit (IPv4 address or IPv6 /64), 20 an hour per /48, 200 a day exchange-wide. Faucet: one claim per account per UTC day, 20 a day per unit, 80 per /48, 500 exchange-wide; a claim pays 0.1 BTC and 10,000 USDT | `lib.rs:186-208`; `engine.rs:9-13`, `:149` |
| Requests: 20 a second per account, 100 a second per address | `crates/fbx-api/src/main.rs:542-568` |
| `WRITER_TRANSACTION_BOUND` is 2 s; `SKIPS_PER_TRANSACTION` = 50 was chosen to stay far inside it on a cold disk | `lib.rs:83-86`, `:260` |
| A new kind, rule version, engine rule or snapshot encoding is a record format change. A format changes only at a launch or a planned-upgrade record that starts a generation. Readers go first | `specs/001a-record-format-1.md` section 2, lines 30-46 |

## 1. Rulings this revision follows

No displacement: an order leaves only by its owner, a fill or its life. Bounded admission in
per-side pools, with room reserved for seats and the bot. A band on the outside feed, which no
trade here moves. A hard 24 h life with bounded expiry work. Caps are quotas, not a Sybil
defence. Nothing changes on the live format-1 journal.

## 2. The design in one table

| Mechanic | Rule a tester is shown | Where it runs |
| --- | --- | --- |
| Pools | Each side holds at most 5,000 orders: 1,000 reserved for seats and the market maker, 3,750 for other resting orders, 250 for one-batch (IOC) orders. A full pool refuses `book_full` | live admission, like PR #350 |
| Band | Buys and sells must be within 10% of the outside reference price; with no fresh outside price, nothing is accepted and the batch is held | admission and replace, replayed |
| Life | An order ends 24 hours after it was accepted. To stay, place it again; it joins the queue afresh | the seal transaction, replayed |
| Caps | A test account may hold 20 open orders; a seat holds up to the market's `max_open` (200) | admission, replayed |

All four are rule version 3 of record format 3 (section 7), named by the new journal's launch.

## 3. Pools: bounded admission with reserved room

### 3.1 Tiers

| Tier | On a test journal | On a pilot-rules journal |
| --- | --- | --- |
| Reserved | An account named by a new kind `seat_reserved {account, seat}`, signed by both operator keys like `pilot_account_enrolled`, which test journals refuse (`ledgers.rs:2110-2112`). The bot's account is one | Every enrolled seat (the bot trades as `maker`) |
| Open | Every other account (faucet-funded, unvetted) | None: only enrolled seats trade |

### 3.2 Pool sizes, per side

| Pool | Test journal | Pilot-rules journal | Who may use it |
| --- | --- | --- | --- |
| `RESERVED_SIDE` | 1,000 | 5,000 | reserved accounts, GTC and IOC |
| `OPEN_GTC_SIDE` | 3,750 | 0 | open accounts, GTC |
| `OPEN_IOC_SIDE` | 250 | 0 | open accounts, IOC |
| Side total | 5,000 | 5,000 | |

Two sides make 10,000, plan 1zu's measured bound, so an outcome still fits a segment 8.5 times.
Per side, not shared, so a one-sided flood cannot block the other side.

**The reserved pool can never be full for a reserved account.** The writer refuses a
`seat_reserved` or an enrolment that would make (reserved accounts) × (their cap) exceed
`RESERVED_SIDE`. Each account's orders on one side are at most its cap, so the reserved orders on
a side are at most `RESERVED_SIDE`, and a reserved account always finds room up to its own cap.
Test journal: 1,000 / 200 = 5 reserved accounts (the bot and four seats). Pilot-rules: 4 seats ×
200 = 800 ≤ 5,000, and up to 25 seats fit. Check: `python3 -c 'print(1000//200, 4*200, 5000//200)'`.

### 3.3 Admission

A Place is refused `book_full` (409, nothing written, as PR #350) when its pool on its side is
full. The check runs after the account's own refusals (PR #350 section 4) and before #350's
whole-book check, which stays as a guard. A replace keeps its slot. An IOC counts until its
batch's outcome. An overdue order (section 5) counts until it is removed. Counts only fall by a
cancel, a fill, an IOC expiry or a life end, so a count read at admission is exact: there is no
later trim to disagree with it (revision 1's Q5 is gone). Pool counts are derived from book state
and tiers, both in the journal and the snapshot, so a standby and a restore admit alike.

### 3.4 The faucet attack, worked through with the real limits

| Step | Need | Cost |
| --- | --- | --- |
| Fill both open GTC pools | 7,500 orders at 20 an account: 375 accounts | 375 sign-ups; 375 claims |
| Hold the IOC lane of both sides | 250 IOCs a side each batch; an account sends 10 a batch (20 a second): 25 accounts a side | 50 accounts, 1,000 requests a second for as long as it lasts, from at least 10 address units |
| Total | 425 accounts | 2.1 days of the exchange's 200 sign-ups, so 3 UTC days; 425 claims need 6 IPv6 /48s in one day or 2 a day over 3 days |
| Money | 20 one-lot buys inside the band at 0.9r hold 180.08 USDT; 20 one-lot sells hold 0.002 BTC | 1.8% of one claim. Free |

Check: `python3 -c 'import math;print(math.ceil(7500/20), math.ceil(250/10)*2, 425/200, 425/80, 20*9+20*0.004)'`.

**What he achieves.** After about 3 days, no other open account can rest an order on either
side, and other open accounts' IOCs race his for the lane every batch. Accounts persist, so he
keeps it: at each life end he re-enters. Genuine sign-ups are crowded out while he registers.

**What he cannot achieve.** Keep out the bot or any seat (3.2). Stop trades between seats, the
bot and whoever holds a slot. Remove anyone's accepted order. Move the band (section 4). Make an
outcome larger than 10,000 points. Make a seal do more than `LIFE_ENDS_PER_SEAL` removals.

**Residual risk, stated plainly.** On test money this denial is cheap and lasting; it is not
self-defeating. The levers are outside this plan: close open sign-up (`FBX_OPEN_REGISTRATION`),
or reserve genuine testers by `seat_reserved` within the 5 slots.

### 3.5 Real money

On a pilot-rules journal every trading account is an identified, enrolled seat, the open pools
are 0, and 3.2's bound makes contention impossible: no seat can deny another room, at any cost.
Money limits it too, and every resting order sits in the band where anyone can hit it. Under the
pilot's `net` cap of 50 USDT and 90,000 sat (spec 1zs section 1), all seats together can rest 5
one-lot buys at 0.9r (9 USDT each) and 9 one-lot sells. A full reserved side, 25 seats × 200
one-lot buys at 0.9r, would hold 45,000 USDT for 0.5 BTC, all filled by a 10% fall, with the move
as the loss. Check: `python3 -c 'print(50/9, 90000/10000, 5000*9, 5000/10000)'`. A 26th seat at
cap 200 is refused at enrolment, so contention never returns silently.

## 4. The band on an outside reference

**Reference.** Under rule version 3 the reference is the outside feed's mid only: Coinbase's
BTC-USDT level-1 mid, as `feed.rs` reads it, usable while under `QUOTE_AGE` (10 s) old and at
most `QUOTE_AHEAD` (1 s) ahead. The last clear is never used. Spec 1zk (`specs/001zk-page-design.md:559-562`)
requires the bot's quotes to be tied to the external reference. **Assumption, not verifiable
here:** the bot reads the same Coinbase mid; the bot code is outside this repo. Slice 1 makes
the bot read `/v1/markets` `reference` so the two cannot differ.

**Rule.** A buy or sell is refused `collar` unless its price is from `⌈r(10,000 − bp)/10,000⌉` to
`⌊r(10,000 + bp)/10,000⌋` ticks, bp = 1,000. Checked at place, replace and queued replace, and
for IOC, against the reference journaled in that record; a same-price size-down modify is not.

| Question | Answer |
| --- | --- |
| Stale feed | No reference: a place is refused `no_reference`, and a seal journals `reference: null` and ends in a hold (spec 1 rule 4). Never a fallback to the last trade |
| Feed disagrees with the book | A batch whose clearing price is more than 10% from the frozen feed reference is held, as the collar does today (`outcome.rs`, `exceeded`). The hold is the only answer |
| Records | `order_accepted`, `order_rejected`, `request_refused` and `seal` gain `reference_at`, the quote's own time. Replay refuses a reference whose `reference_at` is 10 s or more before the record's `time` or over 1 s after it, so freshness is checkable, not trusted |
| A resting order the band leaves behind | Stays. It can fill only at a price the collar holds, so it is inert until the price returns or its life ends |

**What the band stops**, at r = 100,000: every order outside 90,000 to 110,000 USDT. A one-lot
buy must hold at least 9 USDT instead of today's 1 micro-USDT at a price of 0.01 USDT. Reference
walking (review P1): two accounts crossing one lot change nothing, because no trade here feeds the
reference. **What it does not stop:** a flood inside the band (the pools bound that); free test
money; a move of over 10% in a day, which strands orders until their life ends; a wrong or
manipulated Coinbase BTC-USDT top of book (its cost is **not measured**). With one feed, a feed
outage of over 10 s halts trading (decision 3).

## 5. Order life: a hard maximum

**Rule.** Each order has `life_from`, the `time` of its `order_accepted` (a replace makes a new
order, so a new `life_from`). A same-price size-down modify keeps it. It is overdue at a seal
whose `scheduled` ≥ `life_from + ORDER_LIFE`, `ORDER_LIFE` = 24 h. There is no renewal that keeps
priority: to stay, a trader re-enters and joins the queue afresh. On mainnet that means cancel
and place, since `Modify` is refused there (`book.rs:1929`).

**Bounded work.** At each seal, before sealing, the writer ends at most `LIFE_ENDS_PER_SEAL` = 50
overdue orders, by (`life_from`, order id) ascending. The rest are the backlog: they stay open,
tradable and counted in their pool, and end at later seals. A full book of 10,000 synchronised
orders drains in 200 seals, 100 s at 500 ms. 50 follows `SKIPS_PER_TRANSACTION`'s precedent; it is
**not measured** for this work. A seal transaction gains at most 50 removal records and 50
balance records (each removal changes one asset of one account). Check:
`python3 -c 'print(10000/50*0.5, 50+50)'`.

**Gate before real money (G15b).** A benchmark on the pilot's disk class, cold cache, commits a
seal with 50 life ends after a worst-case outcome at 10,000 orders, 1,000 times. It passes when
p99 is under 500 ms, a quarter of `WRITER_TRANSACTION_BOUND`. If not, the constant is lowered and
the benchmark re-run. No latency is claimed until it runs.

| Question | Answer |
| --- | --- |
| Wall time or batches | Journaled wall time: `life_from` and `seal.scheduled`. Exact on replay; a halt does not stretch it |
| Journal growth | At most one life end per accepted order: no amplification over place and cancel |
| Records | New kind `order_life_ended {order}`, then `balances`' records, before the `seal` record. Not `order_expired` (IOC, in an outcome) nor `order_cancelled` (read as the owner's cancel, `replay.rs:908-911`) |
| Timer and halts | The cancel-after timer (draft PR #260) is an ordinary `cancel_all` and does not extend life. A halt (plan 1zt) has no seals, so no life ends; the backlog drains after it |
| API and page | `order_life_s` 86400 in `/v1/markets`; `ends_at` per order; history `expired`, `why: "life"`. Page: "An order ends 24 hours after it is accepted. To keep trading, place it again; it joins the queue afresh." |

**What life does.** It removes abandoned orders and caps time priority at 24 h. It does not free
an active trader's slot: he re-enters at once.

## 6. Replay and balance invariants (review P2)

| # | Invariant | Test |
| --- | --- | --- |
| I1 | Which orders end is a function of immutable keys only: `life_from` and order id, and the seal's `scheduled`. No side counts, map order or arrival inside a batch | `life_ends_are_chosen_by_life_from_then_id` |
| I2 | A restore and a standby choose the same: `life_from` and each account's tier are in snapshot encoding 5 | `a_standby_and_a_restore_end_the_same_orders` |
| I3 | Life ends belong to the seal of their own transaction: replay starts a seal transaction at an `order_life_ended`, takes `scheduled` from the `seal` record that ends that run with the same envelope `time`, and refuses a life end after a `seal` record, outside a seal transaction, not overdue at that `scheduled`, or beyond 50 | `a_life_end_outside_its_seal_transaction_is_refused` |
| I4 | A removal releases the remaining principal (buy: price × remaining lots micro-USDT; sell: remaining lots × 10,000 sat) and any unused fee reserve, through `balances`, which repays format-2 debt first | `a_life_end_releases_principal_and_fee_reserve_and_repays_debt` |
| I5 | Every changed balance is journaled, and the sum of all accounts' funds and the fee account is unchanged by a removal | `a_life_end_conserves_funds` |
| I6 | A release that cannot be applied is a hard error that fails the transaction. The new path must not reuse `release` as it is: it discards `release_fee`'s `None` and `release_lots` returns silently (`engine.rs:1324-1345`) | `a_release_that_overflows_fails_the_transaction` |
| I7 | The band is re-checked on replay against the journaled `reference` and `reference_at` | `a_replay_refuses_a_stale_reference` |

## 7. Switching on: a new journal, format 3

| Item | Rule |
| --- | --- |
| Live format-1 journal | Unchanged. No new kind, field or rule reaches it |
| What is new | Record format 3 = format 2 plus `seat_reserved`, `order_life_ended`, `reference_at`, rule version 3 (two-sided band on the feed, tiers, caps, life) and snapshot encoding 5. Grammar in `check/journal_lines.py`, vectors, Rust parse and print |
| How it arrives | The pilot's custody relaunch (plan 1zb, 1x W10), a wipe the owner approved, launches the new journal at format 3, rule version 3, with the launch terms |
| Readers first | Per 001a section 2: every reader of the new journal reads format 3 before the writer writes it. Old binaries refuse it by `fmt`; roll forward only |
| PR #350 | Its `book_full` stays as the whole-book guard. Its `FBX_ACCOUNT_OPEN_MAX` stopgap guards the format-1 journal until the relaunch, then goes |

## 8. Neighbouring exploits

Spoofing an indicative price: nothing about the open batch is published; keep it so, and add a
random seal end (Xetra, Cboe PAB) with any indicative price. Last-moment cancels: no change while
nothing is displayed. Pool state: publish each pool's count and size in `/v1/markets`, so agents
see `book_full` coming; counts, not prices.

## 9. Build versus buy

Searched 2026-12-10 (revision 1); no library does this, it is engine logic. Bounded admission and
per-account caps follow Binance (`MAX_NUM_ORDERS`, `EXCHANGE_MAX_NUM_ORDERS`,
https://developers.binance.com/docs/binance-spot-api-docs/filters), Kraken's tiered open-order
limits (https://docs.kraken.com/api/docs/guides/spot-ratelimits/) and Cboe's maximum open order
limits (plan 1zu section 7). A two-sided band follows Binance's `PERCENT_PRICE_BY_SIDE`; CME bands
around a reference (https://www.cmegroup.com/education/courses/introduction-to-futures/price-limits-price-banding.html).
No venue found displaces resting orders, which revision 2 now matches. Per-tier pools are
hand-rolled, one counter per pool, because no venue reference for them was found. An
outside-index band follows derivatives venues' index prices (**not re-searched**; assumption).

## 10. Slices, in build order

Each slice: failing tests in their own commit, then code. Each test fails on main.

| Slice | Class | Content | Acceptance tests, by outcome |
| --- | --- | --- | --- |
| 0 Format 3 | A | kinds, `reference_at`, rule version 3, encoding 5, grammar, vectors, readers | `format_3_kinds_parse_and_print`; `a_format_2_reader_refuses_fmt_3_by_name`; `a_format_1_journal_replays_unchanged` |
| 1 Feed reference and band | A | rule-3 reference from the feed only; two-sided band; hold on stale | `a_clear_here_never_moves_the_band`; `a_stale_feed_refuses_places_and_holds_the_seal`; `a_buy_below_the_band_is_refused_collar`; `a_resting_order_left_outside_the_band_stays_open` |
| 2 Tiers and caps | A | `seat_reserved`; tiered `max_open`; the reserved-room bound at designation and enrolment | `the_21st_order_of_an_open_account_is_refused_too_many_open`; `a_sixth_reserved_account_at_cap_200_is_refused` |
| 3 Pools | A | live per-side pools and IOC lane | `a_full_open_pool_refuses_book_full_and_a_seat_still_places`; `an_open_ioc_uses_the_lane_when_the_gtc_pool_is_full`; `a_restore_admits_as_the_primary` |
| 4 Life | A | `life_from`, bounded ends, backlog; I1 to I6 | section 6's tests; `an_order_ends_at_the_first_seal_24_hours_after_acceptance`; `a_replace_gets_a_new_life_and_new_priority`; `at_most_50_orders_end_at_one_seal_and_the_rest_wait` |
| 5 Benchmark | A | section 5's cold-disk run | p99 under 500 ms, recorded |
| 6 API, page, relaunch | B | `/v1/markets` fields, sentences, terms at format 3 | `markets_shows_band_pools_life_and_caps`; browser check of the sentences |

Wrong builds, each turning a test red: last-clear fallback; priority-keeping renewal; map-order
life ends; principal released without the fee reserve; a replace counted as a new slot.

**Real-money gate.** Proposed **G15b: "Book capacity under hostile load: format 3 with rule
version 3 (pools, feed band, 24 h life, tiered caps) is in the format gate and the writer before
G5, slices 0 to 4 green and slice 5's benchmark passed on the pilot's disk class."**

## 11. Decisions for the owner

1. **Reserve room for seats and the bot: 1,000 a side on test journals.** This reverses revision
   1's "no room reserved for the bot". Alternative: no reservation; cost: 500 free accounts
   (10,000 / 20) keep the bot and every seat out.
2. **Pools 1,000 / 3,750 / 250 a side on test journals.** Alternative: no IOC lane; cost: a full
   open pool also blocks open accounts' takers.
3. **One feed; stale means no trading.** Alternative: a second feed (spec 4) before real money;
   cost: a build slice and a second disagreement rule.
4. **Life 24 h, hard, no priority-keeping renewal.**
5. **Test cap 20, seat cap 200.**
6. **The rules arrive with the custody relaunch at format 3.** Alternative: relaunch first at
   format 2 and add them later; cost: a second wipe, or a 2-to-3 planned upgrade no spec defines.

## 12. Where a ruling meets the code, and open points

| # | Point |
| --- | --- |
| R1 | Ruling 1's "enrolled seats" do not exist on test journals: pilot records are refused there (`ledgers.rs:2110-2112`). The reserved pool needs the new kind `seat_reserved`. And "never kept out" holds only with 3.2's bound (accounts × cap ≤ reserved pool); without it, reserved accounts contend with each other |
| R2 | Ruling 2's "price the bot's quotes are already tied to": the exchange's outside price is verified (Coinbase mid); that the bot uses it is not (bot code is elsewhere). Today the exchange itself prefers the last clear, so the band's reference is a rule change, not a reuse |
| R4 | Ruling 4 holds, and pools do not make it a Sybil defence: 3.4's denial costs about 425 accounts, 3 days and no money |
| R5 | Ruling 5 depends on order: these rules need format 3. If the custody relaunch runs before slice 0 is built, they cannot arrive with its launch terms without a second wipe or an undefined format-2-to-3 upgrade (decision 6). **Assumed** from operating notes: no wipe since 2026-11-29, so the relaunch has not run |
| O1 | The pool refusal is live-only and writes nothing, as PR #350's, so the journal shows no refused order. The IOC lane is first come each batch, so an attacker who sends first wins it |
| O2 | Not measured: the cost to move Coinbase's BTC-USDT top of book; `LIFE_ENDS_PER_SEAL` = 50 and the 500 ms pass mark until slice 5 runs. Out of scope: sign-up exhaustion (200 a day) as a denial of service |

## 13. The review's findings and the rulings

| Finding | Ruling | Section |
| --- | --- | --- |
| P1 Displacement buys priority over honest orders; the bot's 4 orders do not ensure room | Fixed by dropping displacement; bounded admission with a reserved pool proven never full for its accounts | 3.2, 3.3 |
| P1 Q1 Crossing orders can be displaced | Fixed: nothing is displaced; excess is refused at admission | 3.3 |
| P1 Reference walking defeats the band | Fixed by a feed-only reference with `reference_at`, a hold when stale, and no last-clear fallback. The band is called an admission filter, with numbers | 4 |
| P1 Q2 Housekeeping can stall the writer | Fixed in design: no displacement work; at most 50 life ends a seal with a backlog; a cold-disk benchmark gates real money. Latency not claimed | 5 |
| P1 Q4 Format 1 cannot take these records | Fixed: format 3 on a new journal at the custody relaunch, readers first; format 1 untouched | 7 |
| P2 Renewal makes 24 h ineffective; `Modify` refused on mainnet | Fixed: hard maximum, re-entry takes new priority; mainnet re-entry is cancel and place | 5 |
| P2 Replay and balance invariants | Fixed by I1 to I7, including the silent-release gap found in `engine.rs:1324-1345` | 6 |
| Caps and the 5,000 split are quotas, not Sybil defences | Accepted: called quotas; sizes derived from plan 1zu's measured bound and the seat policy | 3.2, 3.4 |
