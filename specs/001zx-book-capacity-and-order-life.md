# Plan 1zx: book capacity, order life and a two-sided price band

Status: plan, revision 3, 2026-12-10. Nothing here is built. Class A: matching, journal and
records. Review 1 (`368-codex-terra1.txt`) said REDESIGN; revision 2 dropped displacement. Review
2 (`368-codex-terra2-findings.txt`) said BUILD AFTER fair admission, enforceable expiry, feed
resilience, tier invariants, verified release and replay, and a gated format-3 launch. Revision 3
answers it. It builds on plan 1zu (PR #350, branch `fix/295-bound-outcome-size`): at most
`BOOK_OPEN_MAX` = 10,000 open orders, refused `book_full` at live admission, nothing written.
Code is read on `origin/main` e9b833cf and the PR #350 head 7b29d837.

Every attack states its cost in accounts, money and time. Prices assume r = 100,000 USDT a BTC
for illustration, so one lot (0.0001 BTC) is worth 10 USDT.

## 0. Facts from the code

| Fact | Where |
| --- | --- |
| `Book::seal` takes the seal's `scheduled`, calls `Engine::seal`, which seals every live order, then journals `C` over `sealed_orders()` with `scheduled`. Replay calls `Book::seal` with the journaled `scheduled`, after checking it never goes back | `crates/fbx-server/src/book.rs:2167-2231`; `crates/fbx-core/src/engine.rs:788-822`; `crates/fbx-server/src/replay.rs:774-781` |
| The band is one-sided: a buy above `r(1+c)` or a sell below `r(1−c)` is refused `collar`; c = 10% | `outside_collar`, `engine.rs:1391-1414` |
| The reference is the last clear while under 10 minutes old, else the feed's mid while under 10 s old and at most 1 s ahead | `crates/fbx-api/src/reference.rs:25-41`; `crates/fbx-budget/src/lib.rs:19-23` |
| Freshness is judged at the request's stamp for admission and at the seal's own stamp (`sealed_at`), not `scheduled`. A clock fault skips the seal (`SkipReason::Clock`) | `crates/fbx-api/src/service.rs:1274`, `:1991-2003` |
| The feed is Coinbase's BTC-USDT level-1 mid, fetched every second; an auction, a missing side or a crossed book gives no quote. The process exits if the feed follower stops | `crates/fbx-api/src/feed.rs:85-100`; `main.rs:39`, `:80-84`; `lib.rs:125` |
| `order_accepted` and `seal` journal a reference price only, not its source or time | `crates/fbx-journal/src/record.rs:113-121`, `:159-175` |
| A buy holds `price × lots` micro-USDT plus a 4,000 micro-USDT fee reserve; a sell holds `lots × 10,000` sat and no fee reserve. Every sealed order's fee reserve is released at its first outcome | `check_and_open`, `engine.rs:1131-1232`; `:940-946` |
| `release` ignores `release_fee`'s `None`; `release_lots` returns silently if the account is missing | `engine.rs:1324-1345` |
| `balances` repays format-2 debt first, then writes one record per changed asset per account | `book.rs:1157-1200` |
| A same-price modify to a size no larger keeps the order and its priority; any other modify replaces it with a new id. `Modify` is refused on mainnet | `engine.rs:1240-1290`; `book.rs:1929` |
| The account cap is the engine's `max_open_per_account`: 200 under rule version 1, the market's `max_open` (1 to 200, changed by `limits_changed`) under format 2 | `engine.rs:45`, `:1168`; `crates/fbx-server/src/ledgers.rs:2574-2584` |
| Pilot records (enrolment among them) are refused on any journal that is not pilot-rules. Seats are exactly `auditor`, `maker`, `retail-1`, `retail-2`, one account each. No faucet on pilot-rules journals | `ledgers.rs:2110-2112`, `:1521-1532`; `crates/fbx-journal/src/custody_kinds/pilot.rs:313`; `book.rs:2017-2019` |
| Sign-up with registration open: 5 an hour per address unit (IPv4 address or IPv6 /64), 20 an hour per /48, 200 a day exchange-wide. Faucet: one claim per account per UTC day, 20 a day per unit, 80 per /48, 500 exchange-wide; 0.1 BTC and 10,000 USDT a claim | `lib.rs:186-208`; `engine.rs:9-13`, `:149` |
| Requests: 20 a second per account, 100 a second per address. No exchange-wide request or journal budget: only a 1,024-request queue, and a seal waits behind at most one request | `crates/fbx-api/src/main.rs:542-568`; `REQUEST_QUEUE`, `REQUESTS_PER_TURN`, `lib.rs:90-93` |
| A new kind, rule version or snapshot encoding is a format change, made only at a launch or a planned-upgrade record that starts a generation; readers first | `specs/001a-record-format-1.md` section 2 |
| Format 2 defines `format_upgrade` only from format 1, and refuses one that names a mainnet rail. A format-2 launch needs an empty journal | `specs/001c-record-format-2.md:109`; `crates/fbx-journal/src/chain.rs:113-121`; `crates/fbx-api/src/launch_terms.rs:141-165` |

## 1. The design in one table

| Mechanic | Rule a tester is shown | Where it runs |
| --- | --- | --- |
| Pools | Each side holds at most 5,000 orders: 1,000 reserved for seats and the market maker, 3,750 for other resting orders, 250 for one-batch (IOC) orders, at most 2 per account per batch | live admission, like PR #350 |
| Shrinking cap | A test account may hold 20 open orders; on a side whose open pool is half full or more, at most 5 on that side | admission, replayed |
| Band | Buys and sells within 10% of the outside price; with no fresh outside price nothing is accepted and the batch is held | admission, replayed |
| Life | An order takes part in no batch sealed 24 hours or more after it was accepted. To stay, place it again; it joins the queue afresh | the seal, replayed |

No order is ever removed to make room. All of it is rule version 3 of record format 3 (section 7).

## 2. Reserved seats (review 2, P2)

| Item | Rule |
| --- | --- |
| Test journal | New kind `seat_reserved {account, seat}`, signed by both operator keys like `pilot_account_enrolled` (which test journals refuse). Seats: `maker`, `tester-1` to `tester-4` |
| Pilot-rules journal | The reserved tier is enrolment itself (four seats) |
| One to one | One account per seat and one seat per account; the writer refuses a repeat either way, as `enrol_pilot_seat` does |
| Eligible | The operator's bot account, and testers the owner names and knows in person. Never an account no one can name |
| Revocation | New kind `seat_released {seat}`, both operator keys |
| Orders when tier or cap changes | Each order keeps the pool it was admitted to (journaled state, in snapshot encoding 5) until it leaves. Nothing is moved or removed. An account above a lowered cap keeps its orders and places again once below it |
| Invariant, per side | (orders in the reserved pool held by accounts no longer reserved) + Σ over reserved accounts of max(its cap, its orders resting in the reserved pool on that side) ≤ `RESERVED_SIDE` |
| When checked | At every `seat_reserved`, `seat_released`, enrolment and `limits_changed` (cap up or down), in the writer's transition for that record, so replay re-runs it and refuses a journal that breaks it. A record that would break it is refused until the account's resting orders fall |

Counting max(cap, resting) makes a cap decrease and a revocation safe in sequence (review 3): an
account holding 200 reserved orders whose cap falls to 5 still counts 200, and when it is revoked
those 200 move from its term to the leftovers, so the sum does not grow. A designation or a cap
increase can wait for leftovers to leave, at most a day (section 5). So a reserved account always finds room up to its own cap. Test: 1,000 / 200 = 5
reserved accounts. Pilot-rules: 4 × 200 = 800 ≤ 5,000. Check: `python3 -c 'print(1000//200, 4*200)'`.

## 3. Pools and admission

| Pool, per side | Test journal | Pilot-rules journal |
| --- | --- | --- |
| `RESERVED_SIDE` (reserved accounts, GTC and IOC) | 1,000 | 5,000 |
| `OPEN_GTC_SIDE` (open accounts, GTC) | 3,750 | 0 |
| `OPEN_IOC_SIDE` (open accounts, IOC) | 250 | 0 |

Two sides make 10,000, plan 1zu's measured bound. A Place is refused `book_full` (409, nothing
written, as PR #350) when its pool on its side is full, after the account's own refusals and
before #350's whole-book guard. A replace keeps its slot. An order counts until it leaves: by
cancel, fill, IOC expiry or release after its life (section 5). Counts never fall by a later
trim, so a count read at admission is exact. They are derived from journaled state, so a standby
and a restore admit alike.

**Shrinking cap (ruling).** An open account's cap is 20 orders of any kind. While its side's open
GTC pool holds 1,875 or more (half), a GTC Place on that side is refused `too_many_open` if the
account already holds 5 or more GTC orders there. IOCs count only toward the 20 and the lane
limit. Nothing resting is removed when the cap shrinks.

**IOC lane (ruling).** An open account may hold at most 2 lane slots in one batch. The lane is
still first come within those limits.

### 3.1 The faucet attack, with both rules

An account holding any order above half on a side holds at most 5 there, so above-half orders
need 3,750 / 10 = 375 accounts holding 5 a side; the 3,750 below half need 188 more at 20 each.
Mixing does worse. The lane needs 125 accounts (2 slots a side each, 250 a side), but those can
be the 375 accounts holding 10 GTC orders, which have 10 left under the cap of 20 (review 3), so
the lane adds no accounts.

| Item | Before (revision 2) | With both rules |
| --- | --- | --- |
| Accounts for both GTC pools | 375 | 563 |
| Accounts for both lanes | 50 | 0 more (125 of the 375 above) |
| Total, and days of the 200-a-day sign-up limit | 425, 2.1 days | 563, 2.8 days (at least 3 UTC dates) |
| Faucet claims: /48s in one day, or a day over 3 days | 6 | 8, or 3 |
| Lane traffic | 1,000 requests a second | 1,000 a second, from at least 10 address units |
| Money | 1.8% of one claim an account | the same: free |

Check: `python3 -c 'import math;n=math.ceil(3750/10)+math.ceil(3750/20);print(n, 250//2, n/200, math.ceil(n/80), math.ceil(n/3/80))'`.

**What it buys him.** After about 3 days no other open account rests an order, and his lane
accounts race honest IOCs each batch. Accounts persist; at each life end he re-enters.
**What an honest tester can still do.** Place up to 5 resting orders a side whenever the pool is
under full (it falls at each life end of his orders); send IOCs to the bot and the seats, 2 lane
slots a batch, when he arrives before the lane fills; cancel; ask the owner for a reserved seat.
**What he cannot do.** Keep out the bot or a seat (section 2), remove any order, move the band,
exceed 10,000 points in an outcome, or make a seal do more than section 5's bounded work.

**Stated plainly:** on free money this occupation cannot be made self-defeating. The rules raise
it from 425 to 563 accounts; both need at least 3 UTC dates of sign-ups. The operator's levers are to close sign-up
(`FBX_OPEN_REGISTRATION=false`) and to reset the test journal, which the sign-up page will say
can happen.

**A cheaper rule that does better (proposed beside the ruling).** Share the open GTC pool by the
network an account registered from (its /48, or IPv4 address), as sign-up already counts it:
at most 100 open GTC orders a side per network. Then 3,750 / 100 = 38 networks, against 8 /48s
above. Costs: honest users behind one carrier or campus network share 100; the network tag lives
in the API's sign-up data, not the journal, so it is a live-only rule like `book_full`, and a
coarse network prefix is personal data to keep. Its protection cannot be relied on until the
registration tag is journaled on the account and kept in the snapshot, so a restore and a standby
apply it alike. Check: `python3 -c 'print(-(-3750//100))'`.

### 3.2 Real money

Every trading account is an identified seat, open pools are 0, and section 2 rules out
contention at any cost. Every resting order sits in the band where anyone can hit it. The pilot's
`net` cap (50 USDT, 90,000 sat, spec 1zs section 1) lets all seats rest 5 one-lot buys at 0.9r and
9 sells. A full side, 5,000 one-lot buys at 0.9r, would hold 45,000 USDT and be filled by a 10%
fall. Check: `python3 -c 'print(50/9, 90000/10000, 5000*9)'`.

## 4. The band on an outside price

**Rule.** Under rule version 3 the reference is the outside mid only; the last clear is never
used. A buy or sell is refused `collar` unless its price is from `⌈r(10,000 − 1,000)/10,000⌉` to
`⌊r(10,000 + 1,000)/10,000⌋` ticks. Checked at place, replace, queued replace and IOC, against
the reference journaled in that record; a same-price size-down modify is not checked. A resting
order the band leaves behind stays: it can fill only at a price the collar holds.

| Question | Answer |
| --- | --- |
| Which clock | The writer's trusted clock: the request's stamp at admission, the seal's own stamp at a seal, even a delayed one, never `scheduled`. Fresh: under 10 s old and at most 1 s ahead. A clock fault skips the seal, as today |
| Stale or no quote | A place is refused `no_reference`; a seal journals no reference and ends in a hold. Never a fallback |
| Disagrees with the book | A clear more than 10% from the reference is held, as the collar does today |
| Null pairing | `reference` and `reference_quote` are both present or both null, on every record that carries them |
| Provenance | `reference_at` alone proves age, not source. So the writer journals `reference_quote {source, quote_time, fetched_at, mid, body_sha256}` each time it adopts a new quote, at most once a second, and the raw body is kept in the records bucket under its hash, as long as the segment that holds the record. Orders and seals name the quote's position. Replay checks the hash, the null pairing, freshness at the record's time, and that quote times never go back |
| Binding the price to the body (review 3) | `source` must be one the launch terms list. Replay parses the stored body with the same deterministic parser as `feed.rs` (mid rounded down to the tick, time rounded down to the microsecond); the mid and time it yields must equal the `reference_quote`'s `mid` and `quote_time`, and the `reference` of every order or seal that names it must equal that mid. Any mismatch refuses the journal. A body that is missing or does not hash to `body_sha256` refuses replay on a real-money journal; on a test journal too, since the body is kept with its segment |
| What provenance cannot prove | Coinbase's answers are not signed (**assumption**), so the body shows what we received, not that Coinbase sent it. An auditor checks it against Coinbase's public history |
| Journal growth | At most 86,400 quote records a day, against 345,600 seal and outcome records. Check: `python3 -c 'print(86400, 2*2*86400)'` |

**What it stops**, at r = 100,000: every order outside 90,000 to 110,000 USDT; a one-lot buy
holds at least 9 USDT instead of 1 micro-USDT. Two accounts trading here cannot move it.
**What it does not stop:** a flood inside the band; a move of over 10% in a day (orders strand
until their life); moving Coinbase's BTC-USDT best bid or ask during a fetch (cost **not
measured**).

**Test pilot cost of one feed.** Any feed gap, auction or network fault over 10 s holds every
batch until a fresh quote. That is the price of one feed, accepted for test money.
**Before real money (an item of G15b):** a second independent source; the reference is the
median of the fresh sources, and none when fewer than two are fresh or they differ by more than
1%; a recovery procedure that resumes only after the sources agree for 60 s, with no operator
price override. The 1% and 60 s are proposals.

## 5. Order life: excluded at the first seal past 24 hours

**Rule.** Each order has `life_from`, the `time` of its `order_accepted` (a replace is a new order
with a new `life_from`; a same-price size-down modify keeps it). `ends_at` = `life_from` + 24 h.
`Engine::seal` takes the seal's `scheduled` and leaves out of the batch every live order with
`ends_at` ≤ `scheduled`, marking it lapsed. A lapsed order is never sealed again, so it cannot
trade. Its last possible batch is sealed before `ends_at`, and that batch's outcome follows within
one seal interval.

**Why replay agrees.** The set left out depends only on `life_from` and the lapsed flag (book
state, in snapshot encoding 5) and the journaled `scheduled`, which replay passes to `Book::seal`
(`replay.rs:774-781`). `C` is computed over `sealed_orders()` (`book.rs:2201-2231`), so the seal
record itself commits to which orders were left out: a writer that sealed a lapsed order writes a
different `C`, and replay refuses the journal.

**Bounded release.** At each seal, before sealing, the writer releases at most
`LIFE_ENDS_PER_SEAL` = 50 lapsed orders, by (`life_from`, order id): each gets
`order_life_ended {order}`, its reserves back and `balances`' records. The rest wait. A waiting
order holds its pool slot, cannot trade, and its owner may cancel it at once (it is unsealed). A
modify of it is refused `lapsed`. Halts have no seals, so nothing lapses or trades in a halt; the
first seal after it leaves out every overdue order.

**Per-seal bound.** A removal changes at most two assets of one account (a buy releases USDT
only and a sell BTC only, `engine.rs:1131-1232`, but `balances` may write both after a debt
repayment). So a seal transaction gains at most 50 + 2 × 50 = 150 records. A full book of 10,000
lapsed orders is released in 200 seals, 100 s at 500 ms. Check: `python3 -c 'print(50+2*50, 10000/50*0.5)'`.

**Churn today.** A cancel and a re-place are two requests and about four records. At 20 requests
a second an account makes about 40 records a second; an address unit at 100 a second, about 200;
ten units, about 2,000. Nothing exchange-wide limits it. Fees are paid only on trades.

**Gate before real money (G15b).** On the pilot's disk class, cold cache: (a) a seal releasing 50
lapsed orders after a worst-case outcome at 10,000 orders, 1,000 times, p99 under 500 ms; (b) an
hour of the churn above from ten address units, with seal lateness p99 under 250 ms; (c) after
that hour, a restart that serves within `START_BOUND` (60 s, plan 1j). If any fails, the constant or a new
exchange-wide request budget changes and the run repeats. No latency is claimed before it runs.

API and page: `ends_at` per order; state `lapsed` until released, then `expired` with
`why: "life"`. Page: "An order can trade only in batches sealed before its end time, 24 hours
after it was accepted. To keep trading, place it again; it joins the queue afresh."

## 6. Replay and balance invariants

| # | Invariant | Test |
| --- | --- | --- |
| I1 | A seal leaves out exactly the live orders with `ends_at` ≤ its `scheduled`; `C` covers the rest | `an_order_is_in_no_batch_sealed_at_or_after_its_end`; `a_seal_that_includes_a_lapsed_order_is_refused_on_replay` |
| I2 | Releases are chosen by `life_from`, then order id, and the seal's `scheduled`; never by map order or side counts | `releases_are_chosen_by_life_from_then_id` |
| I3 | Releases belong to their own seal transaction: replay takes `scheduled` from the `seal` record ending that run with the same envelope `time`, and refuses a release after a `seal`, outside a seal transaction, of an order not lapsed, or beyond 50 | `a_release_outside_its_seal_transaction_is_refused` |
| I4 | A release returns the remaining principal and any unused fee reserve through `balances`, which repays format-2 debt first; every changed asset is journaled | `a_release_returns_principal_and_fee_reserve_and_repays_debt` |
| I5 | Funds of all accounts plus the fee account are unchanged by a release | `a_release_conserves_funds` |
| I6 | Under rule version 3 a release that cannot apply fails the transaction and leaves the order open, on every path that releases: the life release, the owner's cancel of a waiting or any other order (`cancel_now`, `engine.rs:1234`), cancel-all, a replace and an IOC expiry. `release` as it is (`engine.rs:1324-1345`) is not used | `a_release_that_overflows_fails_the_transaction`; `a_cancel_whose_release_cannot_apply_fails_and_keeps_the_order` |
| I7 | `life_from`, lapsed flags, pool of each order and tiers are in snapshot encoding 5; a restore and a standby seal and release alike | `a_standby_and_a_restore_seal_and_release_the_same_orders` |
| I8 | Section 2's invariant holds after every tier and cap record, on replay too | `a_designation_that_breaks_the_reserved_bound_is_refused_on_replay`; `a_cap_decrease_then_revocation_keeps_the_reserved_bound` |
| I9 | Section 4's quote checks: listed source, hash, parsed mid and time equal to the record and to every `reference` naming it, null pairing, freshness at the record's time, quote times never going back, body present | `a_replay_refuses_a_stale_or_unpaired_reference`; `a_reference_that_differs_from_its_parsed_body_is_refused`; `a_missing_quote_body_refuses_replay` |

## 7. Switching on: format 3, test journal first

| Item | Rule |
| --- | --- |
| Live format-1 journal | Unchanged |
| Format 3 | Format 2 plus `seat_reserved`, `seat_released`, `order_life_ended`, `reference_quote`, reason `lapsed`, rule version 3 and snapshot encoding 5. Grammar in `check/journal_lines.py`, vectors, Rust parse and print, readers first (001a section 2) |
| Custody relaunch | Goes ahead at format 2 now, as plan 1zb's 1x W10. Real deposits and withdrawals come first. Not gated on this plan |
| Test journal | Format 3 arrives by a second reset of the test journal, a new format-3 launch (test money; the page warns of resets). `launch_terms.rs` today launches only format 2, so slice 6 adds a format-3 launch |
| Real-money journal | Must be launched at format 3 before G15b passes. Under the current code and specs, a pilot-rules journal launched at format 2 cannot take these rules: format 2 defines no upgrade from 2, and the code refuses a `format_upgrade` naming a mainnet rail (`chain.rs:113-121`). Until a 2-to-3 upgrade is specified, its only route is a second real-money journal: every balance withdrawn on chain, a new launch and a second key ceremony (plan 1zr section 2) |
| Alternative | A 2-to-3 planned upgrade. Cost: a spec that does not exist; it would work on a test journal, and on a mainnet journal only if the mainnet-rail refusal is lifted, itself a security decision |
| PR #350 | `book_full` stays as the whole-book guard; `FBX_ACCOUNT_OPEN_MAX` guards journals before format 3 |

A pilot-rules journal at format 2 has four seats, small caps and no faucet pool, so flooding does
not arise; it keeps today's walkable band and has no order life.

## 8. Neighbouring exploits

Nothing about the open batch is published, so there is no indicative price to spoof; with one,
add a random seal end (Xetra, Cboe PAB). Last-moment cancels need no change while nothing is
displayed. `/v1/markets` will show each pool's count and size: counts, not prices.

## 9. Build versus buy

Searched 2026-12-10: engine logic, no library. Admission caps follow Binance
(`MAX_NUM_ORDERS`, `PERCENT_PRICE_BY_SIDE`, https://developers.binance.com/docs/binance-spot-api-docs/filters),
Kraken (https://docs.kraken.com/api/docs/guides/spot-ratelimits/) and Cboe (plan 1zu section 7).
No venue found displaces orders. Pools and lane limits are hand-rolled counters. A median of
outside sources follows derivatives index prices (**not re-searched**; assumption).

## 10. Slices, in build order

Each slice: failing tests in their own commit, then code. Each test fails on main.

| Slice | Class | Content | Acceptance tests, by outcome |
| --- | --- | --- | --- |
| 0 Format 3 | A | kinds, reason, rule version 3, encoding 5, grammar, vectors, readers | `format_3_kinds_parse_and_print`; `a_format_2_reader_refuses_fmt_3_by_name` |
| 1 Feed band | A | feed-only reference, `reference_quote`, two-sided band, hold on stale | `a_clear_here_never_moves_the_band`; `a_stale_feed_refuses_places_and_holds_the_seal`; I9 |
| 2 Tiers | A | `seat_reserved`, `seat_released`, one-to-one, I8 | `a_second_seat_for_one_account_is_refused`; I8 |
| 3 Pools and caps | A | per-side pools, shrinking cap, lane limit | `a_full_open_pool_refuses_book_full_and_a_seat_still_places`; `above_half_an_account_holds_at_most_5_on_that_side`; `a_third_lane_slot_in_one_batch_is_refused` |
| 4 Life | A | exclusion at the seal, bounded release, lapsed state | I1 to I7; `a_lapsed_order_can_be_cancelled_and_not_modified` |
| 5 Benchmark | A | section 5's runs (a), (b), (c) | recorded p99s and start time |
| 6 Launch, API, page | B | format-3 test launch, `/v1/markets` fields, sentences, reset warning | `markets_shows_band_pools_life_and_caps`; browser check |

Wrong builds, each turning a test red: last-clear fallback; sealing a lapsed order; map-order
releases; principal released without the fee reserve; a replace counted as a new slot; a
designation checked live only.

**Real-money gate.** Proposed **G15b: "Book capacity under hostile load: the real-money journal is
launched at format 3, rule version 3; slices 0 to 4 green; slice 5's runs passed on the pilot's
disk class; a second independent price source with the disagreement rule and recovery procedure
of section 4."**

## 11. Decisions for the owner

1. **Reserve 1,000 a side for seats and the bot on test journals** (reverses revision 1). Without
   it, 500 free accounts keep the bot and every seat out.
2. **Shrinking cap 20 / 5 at half, and 2 lane slots a batch.** Alternative: add the per-network
   share (3.1); cost: shared networks and a live-only rule.
3. **One feed on the test pilot, halting when stale; two sources before real money.**
   Alternative: one feed for real money too; cost: any 10 s Coinbase gap halts real trading.
4. **Life 24 h, enforced at the seal; release 50 a seal.**
5. **Custody relaunch at format 2 now; format 3 on the test journal by a second reset.**
6. **The first real-money journal, holding the owner's money alone, launches at format 2 and is
   treated as disposable; the journal that admits anyone else is born at format 3.** Cost: every
   balance withdrawn on chain and a second key ceremony between the two. Alternative: build
   format 3 first, so one real-money journal serves both; cost: the owner's own deposits wait for
   slices 0 to 5. Second alternative: a 2-to-3 upgrade spec, which does not exist.

## 12. Where a ruling meets the code, and open points

| # | Point |
| --- | --- |
| R1 | The shrinking cap is a modest gain: 425 to 563 accounts, still 3 UTC dates. The per-network share does better (38 networks) at the costs stated |
| R2 | 2 slots a batch does not make the lane fair: 125 accounts that send first still fill it. A fair draw would need a deterministic seeded lottery at the seal, not built here |
| R3-R6 | Hold, with precisions: an order can fill in the batch sealed just before `ends_at`, its outcome up to one interval later; a stolen pair of operator keys can grant reserved room; `reference_quote` proves what we received, not what Coinbase sent; sells hold no fee reserve, but the bound counts two assets because of debt repayment |
| R7 | Holds for the test journal. If a pilot-rules journal launches at format 2, G15b cannot pass on it under the current code and specs; the cost is a second real-money journal, or a 2-to-3 upgrade spec that does not exist yet (section 7) |
| O1 | Pool refusals are live-only and unjournaled, as PR #350's. Sign-up exhaustion (200 a day) is itself a denial of service, out of scope |
| O2 | Not measured: the cost to move Coinbase's best price; the 50, 500 ms, 250 ms, 1% and 60 s values until slice 5 and the second source exist |

## 13. Findings of both reviews

| Review, finding | Ruling | Section |
| --- | --- | --- |
| 1 P1 Displacement buys priority; the bot's 4 orders do not ensure room | Fixed: no displacement; reserved pool with a checked invariant | 2, 3 |
| 1 P1 Crossing orders can be displaced | Fixed: excess refused at admission | 3 |
| 1 P1 Reference walking | Fixed: outside-only reference, hold when stale | 4 |
| 1 P1 Housekeeping can stall the writer | Fixed in design: 150 records a seal at most; benchmark gate | 5 |
| 1 P1 Format 1 cannot take these records | Fixed: format 3 on new journals; format 1 untouched | 7 |
| 1 P2 Renewal; `Modify` refused on mainnet | Fixed: re-entry takes new priority; mainnet re-entry is cancel and place | 5 |
| 1 P2 Replay and balance invariants | Fixed in design: I1 to I9 | 6 |
| 2 P1 Open pools occupied indefinitely (and 1: caps are quotas) | Not solvable on free money, said plainly; cost raised to 563 accounts, at least 3 UTC dates; levers and an alternative rule given | 3.1 |
| 2 P1 IOC lane first-arrival race | Partly: 2 slots per account a batch, 125 accounts to hold it; still a race | 3, 12 R2 |
| 2 P2 Reserved status, invariants on change | Fixed: one-to-one, eligibility, revocation, orders keep their pool, invariant on every change and on replay | 2, I8 |
| 2 P2 One feed: price and availability | Test pilot: accepted, halt stated. Real money: two sources, disagreement rule, recovery, in G15b | 4, 10 |
| 2 P2 `reference_at` proves age, not provenance | Fixed as far as possible: `reference_quote` with body hash, raw body kept, null pairing, clocks named | 4, I9 |
| 2 P1 "Hard" 24 h is false | Fixed: lapsed orders are left out of the seal and `C`; release is bounded; API reworded | 5, I1 |
| 2 P2 Churn; two-asset release bound | Fixed: 2 assets a removal, 150 a seal; churn rates stated; churn and restart in the benchmark | 5 |
| 2 P2 Relaunch ordering | Rebutted by ruling: custody relaunch at format 2 is not gated; format 3 reaches the test journal by reset and must be on any real-money journal before G15b | 7 |
| 2 Parameters unvalidated | Accepted: each is a proposal until slice 5 and the second source exist | 12 O2 |
| 3 P2 Cap decrease then revocation breaks the reserved invariant | Fixed: the invariant counts max(cap, resting) per reserved account; a breaking record is refused until orders fall; test added | 2, I8 |
| 3 P2 Quote checks do not bind the used price to the body | Fixed: listed source, deterministic parse, equality with the quote record and every `reference`; a missing body refuses replay | 4, I9 |
| 3 P2 Cancel of a waiting order bypasses atomic release | Fixed: I6 covers every release path under rule version 3, `cancel_now` included; test added | 6, I6 |
| 3 P2 688 double-counts lane accounts; network tag is live-only | Fixed: 563 accounts, at least 3 UTC dates; the network share needs a journaled tag in the snapshot first | 3.1 |
