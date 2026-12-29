# Plan 1zzk: BTC options on the batch auction

Status: plan, 2026-12-30. Class A. Add BTC options to the faucet-funded pilot to give traders a reason
to return for an expiry. The first release trades and settles one series. The operator enables the
feature only on an isolated test-money exchange with the faucet and without deposit or withdrawal
rails. The writer refuses enablement on mainnet terms or when real-money mode can be entered.
All amounts, including collateral, fees and any bot funds, are test money.

## Open questions for the owner

1. Is a capped call acceptable? Recommend yes. Show the cap in the contract name and order ticket.
2. Is zero payout on a failed fixing acceptable for the test game? Recommend yes, with the outage
   rule visible at entry and the affected games voided.
3. How fast should the chain grow? Recommend one series initially, then at most 12 after the
   pilot-shaped capacity check.
4. Should game standings carry a prize? Recommend no. Start with weekly standings and a daily
   forecast score with no payout.

## 1. Build or buy (searched 2026-12-30)

| Reference | Take | Leave |
| --- | --- | --- |
| [Deribit linear options](https://support.deribit.com/hc/en-us/articles/31424932728093-Linear-USDC-Options), [inverse options](https://support.deribit.com/hc/en-us/articles/31424939096093-Inverse-Options) and [listing policy](https://support.deribit.com/hc/en-us/articles/25944688876957-Contract-Introduction-Policy) | European exercise, automatic cash result, 08:00 UTC expiry, daily and weekly expiries, strikes around spot, and a 30-minute index window. | Inverse BTC payout, USDC denomination, settlement through futures, and deeper expiry and delta ladders. Direct USDT transfers over the existing ledger need fewer instruments and records. |
| [CME crypto options FAQ](https://www.cmegroup.com/articles/faqs/frequently-asked-questions-options-on-cryptocurrency-futures.html), [Bitcoin Friday futures options terms](https://www.cmegroup.com/content/dam/cmegroup/notices/ser/2025/01/ser-9509.pdf) and [CME CF benchmark methodology](https://docs.cfbenchmarks.com/CME%20CF%20Reference%20Rates%20Methodology.pdf) | Fixed calendars and strike increments, short expiries and the precedent of a financial fixing. Use independent outside observations in equal time slots. | The 0.02 BTC BFF size, US business-day calendar, futures fixing and delivery, and the licensed USD trade-weighted benchmark. BTC/USDT mids fit the test ledger. This pilot index has weaker manipulation resistance than the CME CF benchmark. |
| [Cboe AIM](https://www.cboe.com/markets/us/options/trading/crossing-orders/) and [Deribit Block RFQ](https://support.deribit.com/hc/en-us/articles/25951371614621-Deribit-Block-RFQ) | Both give competing liquidity providers a chance to respond. For small tickets, gather interest in spec 1's fixed periodic call, initially in one book. | Order-triggered auctions with initiator participation rights, and private block or package quotes. A separate matching path would split the small pilot's liquidity and complicate public auction rules. |
| [OCC collateral disclosures](https://www.theocc.com/getcontentasset/d0a290ae-91bb-449c-b8c6-fb61b87de814/dfc3d011-8f63-43f6-9ed8-4b444333a1d0/pfmi-disclosures-marked.pdf), [Cboe margin manual](https://cdn.cboe.com/resources/membership/Margin_Manual.pdf) and [Cboe portfolio margin](https://www.cboe.com/us/options/portfolio_margining_rules) | Cover the full cash obligation of each short. Use the strike for a put and a contractual maximum for a call. Keep OCC-style scenario offsets for a later design. | An underlying deposit as collateral for an uncapped USDT obligation would require a guaranteed conversion at the fixing. Naked short formulas and portfolio offsets can leave a shortfall, which would require liquidation and loss allocation. |
| [Black and Scholes](https://www.journals.uchicago.edu/doi/10.1086/260062) | Standard European model, with a capped call valued as a long call at its strike and a short call at its cap. | A traded-volatility surface, interest-rate and carry curves. Thin books give little evidence for any of these. |

Repository starting point. [Spec 1](001-crypto-batch-demo.md) gives the auction and public cut,
and [plan 1zzj](001zzj-leaderboard.md) gives the test-money score. Issue 494's supplied gap analysis
points to multiple books over one ledger. `crates/fbx-core/src/engine.rs` keeps spot reserves,
faucet day, and fee income inside an engine. `crates/fbx-server/src/book.rs` owns one engine and
custody state, pays a format-2 faucet claim out of the relevant houses, and journals fees to a
non-trading USDT fee account. `crates/fbx-journal/src/record.rs` checks the single book name.
Find these with `rtk proxy grep -nE 'USDT_FAUCET_MICROS|BTC_FAUCET_SATS|pub struct Funds|pub struct Engine' crates/fbx-core/src/engine.rs`
and `rtk proxy grep -nE 'struct Book|fn faucet|fn fee_ledger|names_the_book|book !=' crates/fbx-server/src/book.rs crates/fbx-journal/src/record.rs`.
The existing faucet claim and its day, asset and house limits apply across spot and options.
The standard claim of 10,000 USDT covers one 100 USDT short put in rule 18. No option token
or per-book faucet is needed.

## 2. Product and listing

1. **Contract.** European BTC call (capped) or put, cash-settled in USDT. One contract is
   0.001 BTC (100,000 satoshis). Quote premium in USDT per contract, one contract per lot and
   0.01 USDT per premium tick (10,000 micro-USDT). Strikes and the index are in USDT per BTC.
   Use checked integers for amounts. With `S` and `K` in cents per BTC, one contract pays
   `10 × max(0, min(S,H) − K)` micro-USDT for a call and `10 × max(0,K − S)` for a put.
   Call cap `H = 5K/4` is an immutable term. A resting limit is a positive whole tick no
   higher than the contract's maximum payout. Zero is valid for a mark or exercise.
2. **Identity.** `btc-20270108-0800-100000-c-125000` is the capped call on 8 January 2027,
   08:00 UTC, strike 100,000 USDT/BTC, cap 125,000. The put is
   `btc-20270108-0800-100000-p`. Canonical decimal whole-USDT strikes without leading zeroes,
   lower-case ASCII, UTC date and time, unique immutable listing. A rule change for a
   listed payoff waits for new series. The chain and order ticket display the multiplier,
   strike, cap, max payout, cutoff and expiry.
3. **Grid.** First release opens one daily capped call, at the fresh dual-source index
   rounded to the nearest 1,000 USDT/BTC (ties down, minimum one grid step). The full pilot
   opens the next daily and next Friday weekly expiry, deduplicated when they are the same
   UTC instant. At a new expiry's listing take the same grid centre and list centre and its
   adjacent grid points for calls and puts, omitting nonpositive strikes. For example an index
   of 100,400 gives 99,000, 100,000 and 101,000. Each expiry's grid stays fixed and the centre
   rolls with the next listing. Refresh the calendar after the 08:00 expiry, once it is
   committed and fresh input is available. A missing listing reference defers that listing;
   only expiries at least one hour away can open. Prefer the nearer expiry if there is room for
   only one complete ladder. Keep an existing weekly ladder when it also becomes the daily.
4. **Life.** Open → fixing → settled or void → archived. Stop taking new, raised or repriced
   orders at 07:30 UTC; cancels stay available until the last eligible sealed batch is
   resolved, then expire all remaining orders and release their holds. A seal must both be
   scheduled and be taken strictly before the cutoff using the healthy writer clock.
   A seal taken in time completes on its frozen inputs even after cutoff or restart. Cancel
   queues drain in writer order; a queued replacement applies the cutoff check when processed.
   Freeze the position set after the last outcome. Settlement is due at 08:00 UTC and cannot
   precede that freeze. Archive after settlement and publication, keeping read-only history.
   A series with orders, holds, unsettled positions or a pending public close still occupies a
   slot. Cap at one until the capacity gate, then at most 12. Never remove a liability to free
   a slot. Disabling admission stops new opening orders and listings, expires unsealed opening
   orders and drains sealed ones before expiring their remnants. Closing and settlement stay
   available until the last liability is gone. A reader must keep supporting the format as
   long as the journal contains it.

## 3. Trading and funds

5. **Auction.** A separate book per series. Use spec 1 rules 2, 4–5 and 8–11 for limit
   GTC/IOC, acceptance order and idempotence, queued changes, one price per batch, maximum
   volume, resting-price improvement and reference tie-breaks. Allocate by price then oldest
   batch; pro-rate by account with largest remainders and per-series rotation. An account
   cannot cross itself in a series, including orders with different position effects. Keep
   rotation sparse. Before a tied win in that series, use the initial rotation from account
   opening as in spec 1. Client order IDs are per account and book, with the first answer
   retained through archival under the existing retention contract. Cancel-all still applies
   across that account's orders, including spot, in writer order.
6. **Clock.** Share the spot 500 ms UTC grid. Give each listed series a persistent distinct
   phase on that grid in a 10-second cycle; each book seals on its own phase. Spot has first
   dispatch priority when both are due; oldest pending durable work is finished before
   starting more. Seals and outcomes use one fenced writer and journal; each outcome is
   still one transaction. An occupied book that misses its slot records a reasoned skipped
   slot, keeps its reserves and waits for the next slot. Recovery coalesces consecutive
   missed slots of the same series and cause in a bounded range record. A clock fault or
   records outage follows spec 1. A book with no open orders (including queued or sealed
   work) has no seal or skip to append; an IOC made on an empty book still gets its next
   eligible outcome. Option work and model updates cannot block on a network read.
7. **Collar.** Use the fresh dual-source underlying of rule 12 and the model of rule 13.
   Let `R` be the model mark in cents per contract, rounded to nearest cent with ties down
   and clamped to [1, max premium] for the auction reference. Let
   `W = max(5, ceil(R/4))` cents, `L = max(1,R−W)`, `U = min(max premium,R+W)`.
   At admission reject buys above `U` and sells below `L`. For a sealed batch apply spec
   1 price selection with frozen `R`, then hold if the result lies outside [L,U]; do
   not clip the clearing price. An absent mark refuses new or replaced orders and holds
   an occupied batch with the existing no-reference semantics. Cancels remain available.
   Journal the model version, observations, rounded mark and band used for admission and
   for each seal, with references to shared inputs where available. With `R=2.00` USDT,
   the band is 1.50 to 2.50; a resting order left outside the band keeps its priority and
   a would-be clear outside it holds.
8. **Shared ledger.** Every account has one available USDT balance for spot, options and fees.
   Option order cash and position cash have separately owned reservations within the same
   total. Reserved cash is included once in cash holdings. One writer rechecks funds and
   commits reserves, positions, fees and journal records together. No spot order can spend
   option collateral and no option order can spend spot reserves. Each account may hold
   both long and short lots in a series; only an explicit close consumes lots. No credit,
   cross-series offsets, early exercise, or liquidation in the pilot.
9. **Acceptance reserves.** Write an immutable position effect on each order. In the table,
   `n` is contracts, `limit` is premium per contract, `M` is max payout per contract
   from rule 1, and `f` is the arriving fee. Both closing effects reserve only their
   own unencumbered position lots. An open order cannot borrow the proceeds of another order.

   | Effect | Side | Reserve at acceptance |
   | --- | --- | --- |
   | Open long | buy | `n × limit + f` USDT |
   | Close short | buy | `n × limit + f` USDT plus `n` existing short lots; their collateral stays locked |
   | Open short | sell | `n × M` USDT, paid before premium is received |
   | Close long | sell | `n` existing long lots; fee comes from proceeds |

10. **Fill and release.** For each matched contract, move the clearing premium from buy to
    sell, routing fees per rule 11. For each filled buy free the limit-minus-clear difference.
    Open-long fills create long lots. Open-short fills move their max payout from order reserve
    to position reserve and create short lots. Close-long fills consume the reserved long lots.
    Close-short fills consume the reserved short lots and release exactly their max payout
    reserve into their owner's available balance. The buy-to-close premium was funded on
    acceptance. Filled lots use the same units whether a trade creates, transfers or extinguishes
    open interest. A partial fill leaves the corresponding limit cash, max-payout cash and
    close-lot lock for the unfilled part. Cancel, size reduction or IOC expiry frees what was
    reserved for the removed lots; only the order-level cash or position-lot lock is freed.
    Replacement is atomic against the released old reserve; position effect changes require
    a new order. Spec 1 keeps the whole arriving buy fee reserve on a size reduction until its
    batch outcome or full cancel. A queued cancel keeps its reserves through the sealed outcome.
    The expiry cutoff cancels order holds first; open-short position collateral remains locked
    until the payout or void commits.
11. **Fees.** Apply spec 1 rule 7 with an initial fixed arriving fee of 4,000 micro-USDT
    (0.004 USDT). Charge once per arriving order that fills, independent of filled contracts;
    a sell pays `min(f, fill proceeds)`. A buy pays from its fee reserve; release that reserve
    on a no-fill result, or when cancelled. The surviving part of a GTC order becomes passive
    after its first outcome and carries no fee reserve. Passive fills pay zero. The same
    non-trading USDT fee account receives all fees; there is no exercise fee or rebate.

## 4. Reference, mark and expiration

12. **Outside input.** Use timestamped best bid and offer for BTC-USDT from Coinbase Exchange
    level 1 and OKX spot ticker, fetched independently over TLS in the background. Use the newest
    observation from each source available as of the evaluation instant, using exchange timestamp
    and capture order to break ties and ignoring out-of-order data. Require positive uncrossed
    quotes, positive quoted sizes, trading mode (from source market status if needed),
    source times no later than the evaluation instant and no older than 10 seconds, and a
    healthy local clock. Reject both if
    `abs(mid1−mid2)/min(mid1,mid2) > 0.005`. The index is the mean of the two mids rounded down
    to cents per BTC. Apply the comparison to exact decimal values before rounding. Spot's last
    trade, option trade prices and the bot never enter the index. Store source ID, bid, ask,
    provider time, receipt time and sequence where available, or a typed missing/stale/diverged
    status. Prove source availability and timestamps before pilot activation with captured
    fixtures from both public feeds, including an outage and divergent quotes.
    [Coinbase level 1](https://docs.cdp.coinbase.com/api-reference/exchange-api/rest-api/products/get-product-book)
    and [OKX spot ticker](https://www.okx.com/docs-v5/en/#order-book-trading-market-data-get-ticker).
13. **Mark.** Use Black–Scholes with zero carry and rate, ACT/365 UTC time to expiry and the
    dual-source index. Multiply the per-BTC value by 0.001. For volatility use the square root
    of mean squared consecutive valid one-minute log returns in the previous 24 hours, annualised
    by `sqrt(365 × 24 × 60)`. Use only adjacent minute slots; with at least 720 such returns clamp
    volatility to 30–200% annualised. Otherwise use a disclosed 70% starting value. Quantise the
    mark to premium ticks (nearest, ties down) in [0, max payout]. The call mark is the difference
    of the two vanilla call values before rounding. Version the numerical method and pin
    cross-platform rounding vectors at band boundaries; the writer's balance calculations use
    integer premium and payout only. Publish the model mark and delta, gamma, theta per day and
    vega per volatility point per contract, with input volatility, timestamp, version and quality.
    Mark and greeks come from the same outside input, never from orders. The public mark updates
    from the journaled minute index and the latest public seal mark is identified separately.
    From cutoff through resolution the last available mark is labelled fixing and excluded from
    ranking samples. On a stale or divergent minute omit the current mark and retain the last
    valid value as stale for display. Publish IV from the latest public clearing premium using
    the underlying and time of that clear. For puts solve the vanilla model only if the price
    is strictly between its no-arbitrage bounds and the solution is in (0,500%] annualised.
    Capped calls can have multiple solutions; leave market IV null and show model input
    volatility. Do not infer IV from bid and ask, label IV as historical if from an older
    public clear, and omit it in fixing or on terminal series.
14. **Fixing.** For expiry `E`, use 30 once-per-minute slots at the midpoint of each UTC
    minute in `[E−30 min,E)`, shared by all expiring series and the daily contest. At the slot
    use rule 12 with observations received by that instant; the writer may commit later.
    Record one sample or a gap for each slot. Samples cannot be replaced by late quotes, shifted
    timestamps or a fresh fetch on restart. The fix is the mean of valid slot indices rounded
    down to cents per BTC, with at least 27 valid slots and no run of more than two missing
    slots, including at the ends. When the daily contest is enabled, publish the same fixing
    even on a day without an option expiry. Neither single-source prices nor forward fills
    stand in for missing slots. When required coverage fails, record a test-only void. There
    is zero exercise payout, all short collateral is released, and completed premiums and fees stand.
    This is a published contract term. Freeze the affected game results rather than estimating a
    winning price. A missing writer at expiry delays resolution; it cannot shift the window.
15. **Exercise and payout.** After the expiry clock and the drains in rule 4, fix all series at
    that expiry with the same immutable evidence and fixing ID. For each series calculate its
    integer cash per contract with rule 1. Automatically exercise all positive-payout long lots
    and assign all corresponding short lots. Pay from each short's locked cash, pool only in the
    atomic settlement calculation and credit each long exactly `lots × payout`. Release the
    unused short collateral and zero the positions and their locks in the same transaction.
    Zero payout closes at or out of the money without exercise. No discretionary exercise.
    Report fully paid or void after the archive-confirmed public cut. Distinguish expired
    worthless from void.
16. **Records and proof.** Listing, cutoff and terms; versioned index samples/gap ranges;
    book-keyed orders, holds, seals, skips, outcomes, fills, position changes and balances;
    fixing with slot evidence, validity mask and reason; and one settlement transaction per
    series with a summary, each account's exercise/assignment/expiry and resulting balances.
    Settlement keys are the immutable series IDs; chain position identifies the one outcome.
    No second fixing for an expiry and no second settlement for a series. Keep the per-series
    public cut behind the entire settlement transaction and report an expiry-wide state until
    all its series are published. A restart after fixing or after commit-before-reply resumes
    the remaining units without re-debiting. If the records or lease are unavailable, expose
    pending, keep reserves and finish after recovery. No live feed calls on replay.
17. **Verifier.** Replay the accepted reserve and position-lot checks, price, fills, fee
    movements and cutoff; reproduce the fixing, payoffs, residue release and positions from
    journaled integers. Check both sides have equal total lots before and after every fill;
    per-account and per-series reserved cash and locked lots are exact and nonnegative.
    Cash conservation is the sum of available, reserved and held USDT across users,
    houses and fee ledger, counting each once. Premium and exercise are transfers; fees
    increase the fee ledger by the total debited, and neither changes total USDT or BTC.
    The verifier checks ordering, evidence and completeness, independent of the live writer's
    stored balances. Raw quote evidence explains the venue's decision; it cannot prove an
    outside publication was authentic or complete. Include valid, absent, divergent, and
    truncated expiry vectors, changed price/amount, wrong series, duplicate and restart across
    snapshot and generation cases. A correction triggers the existing integrity incident
    process; emitted exercise records are never overwritten.
18. **Worked cash cases.** Each row is a change from before the opening order through settlement.
    Both orders arrive and fill one contract. Strike 100,000 USDT/BTC; call cap 125,000.
    At 140,000 the call pays 25 USDT. At 80,000 the put pays 20 USDT.

    | Position | Cash locked at order | Cash premium net of fee | Expiry transfer | Collateral returned | Change in owned USDT |
    | --- | ---: | ---: | ---: | ---: | ---: |
    | Long call | 3.004 | −3.004 | +25.000 | 0 | +21.996 |
    | Short call | 25.000 | +2.996 | −25.000 | 0 | −22.004 |
    | Long put | 4.004 | −4.004 | +20.000 | 0 | +15.996 |
    | Short put | 100.000 | +3.996 | −20.000 | 80.000 | −16.004 |

    Each pair plus 0.008 USDT to the fee ledger sums to zero. Releases move owned funds within
    a balance and never count as profit. At a fix of exactly 100,000 both series pay zero
    and return all their short collateral. A fixing with 30 valid samples at 80,000 gives a
    20 USDT put payout. With the same observations except three consecutive gaps, the put
    voids and returns all 100 USDT. For a partial call fill, reserve 6.404 for a two-lot
    buy limit 3.20, fill one at 3.00, then hold 3.20 for the passive remainder and release
    0.20. Cancel returns 3.20. A two-lot opening short with 50 locked moves 25 to position
    collateral, keeps 25 for the order, then releases 25 on cancel. Neither can spend the
    other's reserve through spot. To close the surviving call, the short buys with limit 4.00
    and reserves 4.004 in free USDT plus its short lot. The long locks its one lot to sell.
    The close at 4.00 consumes both lots and releases the 25.00 only at commit. A second close
    of either locked lot is refused. The checked trade ledger must reconcile through restart.

## 5. Liquidity and the game

19. **Operator quote.** Use a marked, prefunded test account on the same API, with all
    normal reserves and fee/priority rules. Start with one contract per quote and half-spread
    `max(0.05 USDT, ceil(0.20 × mark to the tick))`, rounding bid down and ask up.
    Quote inside the admission band; withdraw a side that would be outside the band, at zero,
    crossing the bot's own quote, or over the payoff ceiling. Prefer inventory-closing size
    before adding exposure; cap gross at two contracts per series and 250 USDT of total
    max-payout risk, including pending orders and excluding earned premium. Use short-lived GTC
    quotes with a journaled lifetime through at most two eligible seals. Reprice on fresh
    inputs, cancel on a stale, fallback-volatility or divergent input, and suppress placement
    until a queued cancel is confirmed. The writer expires old quotes even if the bot dies.
    The operator can suspend bot quoting, and the suspension is public. The bot sees the same
    public outcomes as other traders, and marks and fixings use outside inputs. Mark its quotes
    as operator activity in aggregate statistics. Report spread, participation, expired quotes
    and outstanding collateral.
20. **Leaderboard marks.** At the existing public watermark of plan 1zzj, add
    `sum((long − short) × mark)` to held value in USDT. Collateral remains in held cash;
    premiums and fees are already in balances. On settlement the mark term disappears as
    payout moves cash. Use the same historical mark cut for period start, return and drawdown.
    At new marks with exposure and no usable mark report incomplete and withhold ranking
    samples until a fresh mark or settlement. Example, the call pair of rule 18 at a 5 USDT
    mark has +1.996 and −2.004 USDT P&L before expiry; the fees are the difference.
21. **Weekly options league.** Start and end Monday at 00:00 UTC. Use weekly net premium and
    exercise cash flows after fees plus the change in signed option mark value; spot
    revaluation never enters the league score. Compute percentage return on the group's
    starting total test equity plus in-period faucet value, with positive denominator required.
    Require options fills on two distinct UTC days, count distinct filled batches for activity
    and break equal returns by lower option P&L drawdown then shared rank. Suppress a final
    score if the endpoint marks are missing and void the week's league if an expiry in it
    voids. Publish no payout and no resets to cash balances.
22. **Call the close.** One verified opt-in forecast per linked group each UTC day, in cents
    per BTC, submitted before 07:30. A sealed entry is immutable; repeated requests return
    the first entry. Show guesses only once entries close. Rank by smallest absolute distance
    to that day's fixing, with shared ties. A missing fixing voids that day. The contest never
    changes cash, ranks in the options league, or the fixing. Example, guesses of 80,250 and
    79,750 tie at a valid 80,000 fix.
23. **Abuse controls.** Reuse the competition mailbox, network, restricted key, faucet quota,
    hidden-name and linked group rules of plan 1zzj with its operator review and unlink workflow.
    Link holdings and standings across the week at both ends. On linked guesses keep the
    earliest entry. Exclude operator accounts and mixed operator groups from ranking.
    Use each seal's option mark in the existing rule for concentrated two-party execution
    profit; combine linked counterparties before attribution, keep losses and fees and
    withhold suspect results for review with reasons. Distinct batch count and rank eligibility
    give no reward for order splitting, wash volume or cancel spam. Record entry time and
    policy version, publish handles only, and keep private linking evidence private.
    Use no real prizes. Separate identities can still coordinate, and shared networks can
    link legitimate users; report both in review.

## 6. Public and private data

24. **Public cut.** Use spec 1 rule 13 and [public market data](001zzi-public-market-data.md).
    Publish the aggregate resting depth after a public outcome, plus clears, price, size,
    timestamps and public batch IDs. Use the last archive-confirmed outcome for that book;
    an open batch's orders, indicative price, imbalance and changes are never public. Before
    the first outcome return empty lists. Include next eligible seal time, last public
    outcome watermark and state, stale mark status and fixing/settlement metadata. Marks and
    analytics that update without a trade use public index inputs only. Use no public account
    IDs, per-account positions, or order IDs.
25. **Routes.** Signed requests and session/CSRF follow the existing API. Prices and money in
    responses are decimal strings in named units, count in contracts, and every answer has the
    existing watermark and generation. Use exclusive journal cursors for history and archived
    series and bound page sizes per existing conventions. Without options enabled or any
    retained option state, return 404. While draining, keep reads, cancels and close orders
    available and disallow opening orders. Publish typed reasons for capacity, no reference,
    cutoff, over-reserve and stale positions. A missing known fixing is pending or void,
    distinct from 404.

    | Route | Who | Answer or action |
    | --- | --- | --- |
    | `GET /v1/options/series` | anyone | Chain by expiry, strike and right; expiry/status filters and paged archive; terms, mark, greeks and IV status |
    | `GET /v1/options/series/{series}/book` | anyone | Resting depth and public outcome |
    | `GET /v1/options/series/{series}/trades` | anyone | Paged public clears for the series |
    | `GET /v1/options/positions` | read | Own long/short lots, close-lot locks, USDT collateral, mark and as-of cut |
    | `GET /v1/options/exercises` | read | Own paid or received amounts, released collateral, worthless expiries and voids |
    | `GET /v1/options/settlements` | anyone | Paged fixing and settlement summaries with coverage, verdict, payout per contract and evidence reference |
    | `GET /v1/options/orders/open` | read | Own order effects, remaining contracts, batch state and holds |
    | `POST /v1/options/orders` | trade | Series, client ID, effect, limit, contracts and TIF |
    | `POST /v1/options/orders/{id}/modify` and `POST /v1/options/orders/{id}/cancel` | trade | Match existing order changes and queued answers, with journal-unique order IDs |

26. **Surfaces.** Keep OpenAPI, public CORS, reference docs and `llms.txt` in sync with
    enabled routes and document cash locks, the cap, cutoff and void. MCP exposes
    `list_option_series`, `get_option_book`, `get_option_trades`, `get_option_settlements`,
    `get_option_positions`, `get_option_exercises`, and signed place/modify/cancel/list tools
    over these same routes. The Market page adds Options with an expiry picker and a chain
    with calls and puts either side of the strike, collapsing to right tabs on a phone.
    Show resting bid/ask, clear, mark, delta and model vol; details show greeks/IV, collateral
    preview and fixing status. Signed-in traders can place, cancel and see settlement in the
    same journey. Signed-out visitors can see the chain and the test-money sign-up path.

## 7. Capacity and format

27. **Initial caps.** One series, 16 open orders per series (sealed included), 4 per
    account per series and 16 option orders per account across the pilot, in addition to
    existing exchange-wide limits. Allow at most 32 distinct accounts per series across
    positions and open orders together. Cap at 8 gross contracts per account/series
    including outstanding open orders; closing need not consume new gross allowance.
    Make every cap check in writer order; release a slot on fill, cancel or settlement as
    appropriate. No unbounded scans during a seal; expire and settle only the bounded set for
    that series. Keep the request limiter and use existing retention for historical orders.
28. **Growth.** Plain one-seal/one-outcome at 500 ms adds 345,600 rows/day per series even
    when empty, or 4,147,200 for 12. At one slot per 10 seconds this falls to 17,280/day per
    continuously occupied series or 207,360 for 12, before orders, money and recovery events.
    Entirely empty books write zero batch rows, and the shared sampling adds up to 1,440
    rows/day, including invalid minute observations. List, cutoff, fixing and exercise add
    bounded records per expiry. At 550 bytes/row as a heap sizing illustration
    ([plan 1zm](001zm-bounded-start-statements.md)), 17,280 rows cost about 9.5 MB/day,
    207,360 about 114 MB/day. For a deliberately heavy sizing case allow six extra outcome
    rows per open order (fill, position, rotation, expiry, fee release and balance), plus
    one fee-ledger row per batch. With 16 orders, this budgets 99 rows per occupied slot
    including seal and outcome, or 855,360 rows/day for one constantly full book. Count
    requests, queued changes, listing and expiry records separately. Require the format
    review and rehearsal to validate the row budget and measure actual bytes including
    indexes, archive and retained history. Reproduce the row arithmetic with
    `python3 -I -c 'd=86400; print(4*d,48*d,2*d//10,24*d//10,d//60,(2+6*16+1)*d//10)'`.
29. **Gate.** The permitted capacity is one until measured, with no promise that the host
    sustains even one until checked. Use the [#375 plan](001zy-settlement-within-the-writer-bound.md)
    and `crates/fbx-server/examples/outcome_commit.rs` as the baseline. Test 0, 1, 6 and 12 on
    a pilot-shaped rig with the actual spot cap, grown journal, production fsync and lease
    settings. Fill a full option book at distinct prices and with partial IOC fills, align
    option work with a busy spot seal, settle an entire expiry with the caps full, and repeat
    with archive lag, restart and a missing feed. Measure rows/bytes/day, memory, cold start,
    and time from scheduled seal to commit for spot and options, including queue wait. Require
    no extra spot skips in steady load, p99 option slot to commit below 500 ms under steady
    mixed load, no append beyond half the existing 2 s transaction limit in the rehearsal,
    all expiries paid once and existing recovery budgets met. Require enough measured disk
    headroom for at least seven days of that traffic under the current retention policy.
    Use the largest passing rung for admission, lower limits on further listings if headroom
    falls and keep working off outstanding collateral. Bandwidth benchmarks on a test DB
    alone do not establish pilot capacity. Add a repeatable `options_capacity` example by
    extending the existing harness; its eventual command is
    `cargo +1.96.0 run --release --locked -p fbx-server --example options_capacity -- 0 1 6 12`
    with the disposable pilot-shaped fixture, no change to `crates/fbx-budget` bounds.
30. **Engine and record contract.** Extract one writer-owned cash ledger, including the fee
    account, and keep small book engines with per-series effect and reservation hooks.
    Preserve spec 1's allocation core and spot units, explicit idempotent request scope,
    publication cut and one journal/lease. Plan record format 3 and snapshot encoding 6.
    Replace the single-book assumption with a typed book ID on book-scoped records, a
    listing registry and schedule/phase state. Cover options terms, fixed samples and skipped
    ranges, option reserves/positions and exercise records. Pin the bytes of book-keyed seal
    commitments, new record kinds and state encodings in their own reviewed format work.
    Update append validation and vectors in `fbx-io`, reader/walk and format checks in
    `fbx-journal`, snapshot/replay in `fbx-server`, and `fbx-verifier`,
    segment/recovery tools, history and read models. Preserve old format and snapshot reads.
    Existing faucet accounts and balances carry forward on the pilot. Rehearse the forward
    format switch from the pilot's current format and snapshot on a disposable copy. The terms
    explicitly opt in and the reader floor rises before the first new record. Refuse old
    readers at the new floor.
    No sharding or chunked series outcome in the pilot.

## 8. Build slices

Each release is opt-in on a faucet-only exchange. Use test/check commits that fail first,
implementation commits separately, and wrong builds, adversarial review and a production-shaped
rehearsal for the money and journal paths. Names below are acceptance cases for the builders.

| Slice | Release | Acceptance |
| --- | --- | --- |
| S1, one tradable capped call | One daily capped call on the test pilot plus minimal order, book, position and settlement API/docs. Two faucet accounts can trade by API with the switch on. Implement only the common ledger path, one book, the dual-source index, cutoff and atomic settlement. | `test_pilot_one_call_trades_and_settles_once`: two accounts claim, cross at 3, lock 25 for the short, reject spending it on spot, cancel the rest, restart after fixing, settle at the cap exactly as rule 18, verify independently and read the public trade. Repeat with a bad fixing and with the switch off on non-test terms. |
| S2, daily and weekly chain | Add puts and the rolling, capacity-gated grid with archived series and per-series read cursors. | `daily_weekly_grid_dedupes_and_replays_the_cash_secured_put`: one Friday ladder serves both schedules, rolls on the next eligible day, and pays the 80,000-fix put in rule 18 after restart. With every slot occupied a further listing is refused; a second series cannot spend the same reserve. Run rule 29 before enabling more than one. |
| S3, trader surfaces | Complete rule 25 routes, chain on Market, OpenAPI, docs, `llms.txt`, CORS and MCP. | `option_chain_shows_only_public_outcomes_and_my_exercise`: signed out, an order in the open batch never appears; signed in, place, see, cancel, exercise, and reconcile on a phone and through the MCP read tools. |
| S4, operator quotes | Add the model bot with reserve, age and crowding limits. | `bot_expires_quotes_on_stale_input_and_respects_cash_risk`: a valid wide one-lot quote fills; a stale or killed bot leaves no long-lived quotes and never spends over its pending-plus-open risk limit. |
| S5, options P&L | Add journal-cut mark valuation to the existing board. | `options_mark_to_fix_does_not_double_count_collateral`: rule 20 matches before the fix and rule 18 afterwards without double-counting premium, payout or reserve. An invalid mark with exposure withholds a rank sample. |
| S6, weekly league | Add UTC weeks and rule 23 ranking controls for option activity. | `weekly_option_league_scores_linked_traders_once`: linked accounts with wash fills cannot create two ranks or boost return by passing premium. |
| S7, call the close | Publish the forecast entry and daily result after the same fixing, without prizes. | `daily_forecast_closes_before_fixing_and_ties`: a retry repeats the first guess, a post-cutoff guess is refused, rule 22 ties, and insufficient coverage voids the day. |

S1 starts with a separately reviewed, independently releasable format slice (rule 30)
before enabling the trading part. Reader and append fixtures accept the pinned option format,
old spot lines and snapshots replay as before, a wrong book or truncated expiry is rejected,
and an older reader fails closed at the new format. That format release emits no option
records. The first feature release enables the complete S1 journey. Split the shared-ledger
refactor from option activation under the same S1 release gate if review needs a separate
spot-only proof. For the implemented S1 acceptance and independent replay, add integration
targets `options_pilot` in `fbx-server` and `options_expiry` in `fbx-verifier`; run
`cargo +1.96.0 test --locked -p fbx-server --test options_pilot` and
`cargo +1.96.0 test --locked -p fbx-verifier --test options_expiry` in the wrapper's
disposable DB and object store environment. The review walks place, see, cancel, restart,
reconcile, and checks wrong builds that reserve after fill, change the fixing window on
restart or publish part of a cash settlement.

## 9. Before real money and later margin

31. **Real-money gate.** A separate owner-approved product plan must cover jurisdiction and
    market admission, the derivative agreement and cash-settlement disclosures, benchmark
    permissions and operating oversight. Require a robust independent multi-venue benchmark
    with a pre-agreed same-window fallback and audited price-dispute process. Resolve an
    outage with a governed fixing and suspended exercise pending resolution, replacing the
    pilot's zero-payout rule. Prove custody and USDT reconciliations, solvency and withdrawal
    isolation, stress, default handling, operator separation and surveillance, failover
    and recovery against the live liabilities. Get a separate sign-off on contract cap and
    tick policy, bot funding, and the measured host limits. Isolate game rankings from real
    funds. Start real market design with full collateral and no leverage.
32. **Later, isolated portfolio-margin rehearsal only.** Follow OCC TIMS-style scenario
    repricing across price and IV shocks, including gap and liquidity add-ons, concentration
    floors and collateral haircuts. Initial margin reserves for orders and positions;
    maintenance is the trigger for freezing increases, cancelling risk-increasing orders
    and running the account through a bounded risk-reducing liquidation auction. Journal
    the inputs, maintenance breach, liquidation choice and fills. A failed auction needs a
    funded default waterfall, stop rules and an independently reviewed no-unfunded-loss
    argument before any launch. Acceptance in a separate test-only slice: portfolios with
    an offset require less margin only where all stress scenarios pass; a price gap with no
    bidders takes the funded fallback without duplicate debits on restart. No pilot margin
    or liquidation code is required for S1–S7.
