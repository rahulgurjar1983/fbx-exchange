# Plan 1zzk: BTC options on the batch auction

Status: plan, revised 2026-12-31 for S1 replay. Class A trading, Class B format pass. Add BTC options to the
faucet-funded pilot to give traders a reason to return for an expiry. The calls are plain European
calls with no cap. A seller's worst loss is always known and always covered, in one of three ways
(rule 12). Every expiry settles, through a fallback ladder for the settlement price (rule 18). The
first release trades and settles one series. The operator enables the feature only on an isolated
test-money exchange with the faucet and without deposit or withdrawal rails. The writer refuses
enablement on mainnet terms or when real-money mode can be entered. All amounts, including
collateral, fees and any bot funds, are test money.

## Decisions (2026-12-30)

The owner answered the four open questions of the first draft.

1. Capped calls: no. "Enable sellers to know worst loss via spread orders, or require legging into
   spreads, or margin." Calls carry no cap. Rule 12 specifies all three ways and the release of
   each: BTC cover and legging first, spread orders later, margin last.
2. Failed fixing: a zero payout is no. "Can't expiry be made resilient to this. E.g. use the last
   traded price from exchange or outside." Rule 18 is an ordered ladder that always ends in a
   price. Voided games are gone, except where a game's own rule needs one (none does now).
3. Chain growth: as recommended. One series first, then at most 12 after the capacity check.
4. Prizes: as recommended. None. Weekly standings and a daily forecast score.

New questions raised by these changes, each with a recommendation:

1. Legging needs two series (a short call and a long call at another strike). Decision 3 says one
   series first. Should the first release list two call strikes so legging works on day one?
   Recommend no. Keep one series in S1, where sellers hold BTC (rule 13). Legging ships in S3,
   right after the capacity rung of two series passes (rule 33).
2. The settlement house gets its first 10,000 test USDT through the recorded faucet path
   (rule 38).
3. The delayed fixing limit is six hours (rule 42).

## 1. Build or buy (searched 2026-12-30)

| Reference | Take | Leave |
| --- | --- | --- |
| [Deribit linear options](https://support.deribit.com/hc/en-us/articles/31424932728093-Linear-USDC-Options), [inverse options](https://support.deribit.com/hc/en-us/articles/31424939096093-Inverse-Options), [listing policy](https://support.deribit.com/hc/en-us/articles/25944688876957-Contract-Introduction-Policy) and [index prices](https://support.deribit.com/hc/en-us/articles/25944739377309-Index-Prices) | European exercise, automatic cash result, 08:00 UTC expiry, daily and weekly expiries, strikes around spot, a 30-minute index window, and an index that drops a stale or invalid source and, with one valid feed, uses that feed. | Inverse BTC payout, USDC denomination, settlement through futures, and deeper ladders. Deribit publishes no fallback after its whole index fails, so rule 18 is our own ladder built from the pieces below. |
| [CME crypto options FAQ](https://www.cmegroup.com/articles/faqs/frequently-asked-questions-options-on-cryptocurrency-futures.html), [Bitcoin Friday futures options terms](https://www.cmegroup.com/content/dam/cmegroup/notices/ser/2025/01/ser-9509.pdf) and [CME CF benchmark methodology](https://docs.cfbenchmarks.com/CME%20CF%20Reference%20Rates%20Methodology.pdf) | Fixed calendars and strike increments, short expiries, a financial fixing from independent outside observations in equal time slots, and a median or mean of slots so one large trade cannot set the price. | The 0.02 BTC BFF size, US business-day calendar, futures fixing and delivery, and the licensed USD benchmark. This pilot index has weaker manipulation resistance. |
| [Cboe SOQ settlement](https://cdn.cboe.com/api/global/us_indices/governance/SOQ-Settlement-of-Standard-AM-Settled-Index-Futures-and-Options.pdf) and [rule filing SR-CBOE-2026-061](https://cdn.cboe.com/resources/regulation/rule_filings/pending/2026/SR-CBOE-2026-061.pdf) | Precedent for the last two ladder steps: settlement waits until a valid value exists (the SOQ waits until every constituent has opened), and when a value is unavailable the last closing value is used. | Equity opening mechanics and the clearing house's own rules. |
| [Cboe complex order handling](https://www.cboe.com/markets/us/options/trading/complex-orders/), [complex book process](https://cdn.cboe.com/resources/techspec/technical-specifications-cboe-titanium-u-s-options-complex-book-process.pdf) and [legging into individual series](https://www.cboe.com/document/tech-spec/content/technical-specifications/cboe-titanium-u.s.-options-complex-book-process/order-book-matching/legging-into-individual-series) | A vertical is one two-leg order with the same expiry and right and different strikes. A complex order may trade by legging into the simple books when the net price is met at the simple prices. Price checks on vertical spreads. | The separate complex book with its own price, the 100 ms complex auction and leg-up to 16 legs. Our books clear once a batch, so a second price source would break "one price a batch". Rule 15 takes only the legging idea. |
| [Müller and Pokutta, combinatorial markets with singleton and swap orders](https://arxiv.org/pdf/1404.6546) | Linked orders can clear in one uniform-price auction as a joint problem, with prices from the dual of the clearing conditions. | The joint solve. It lets spread orders move the price of every series and needs a solver in the writer. Rule 15 records it as the later upgrade and chooses a bounded greedy pass now. |
| [Deribit Block RFQ](https://support.deribit.com/hc/en-us/articles/25951371614621-Deribit-Block-RFQ) and [Cboe AIM](https://www.cboe.com/markets/us/options/trading/crossing-orders/) | Competing providers answer; for small tickets use spec 1's periodic call, initially in one book. | Order-triggered auctions with participation rights and private package quotes. |
| [OCC collateral disclosures](https://www.theocc.com/getcontentasset/d0a290ae-91bb-449c-b8c6-fb61b87de814/dfc3d011-8f63-43f6-9ed8-4b444333a1d0/pfmi-disclosures-marked.pdf), [Cboe margin manual](https://cdn.cboe.com/resources/membership/Margin_Manual.pdf) and [Cboe portfolio margin](https://www.cboe.com/us/options/portfolio_margining_rules) | The covered-call, spread and cash-secured-put collateral rules of rule 12 follow these: a covered call is backed by the underlying, a spread by the strike difference, a short put by the strike. Scenario margin is the outline of rule 36. | Naked short formulas and portfolio offsets for the pilot: they can leave a shortfall that needs liquidation and loss allocation. |
| [Black and Scholes](https://www.journals.uchicago.edu/doi/10.1086/260062) | Standard European model for plain calls and puts. | A traded-volatility surface, interest-rate and carry curves. |
| [Kraken ticker](https://docs.kraken.com/api/docs/rest-api/get-ticker-information/) and [Bitstamp ticker](https://www.bitstamp.net/api/#tag/Tickers) | Cheap public BTC/USDT quotes for the extra sources of rule 18, step 3. | Their order books and any private feeds. |

Repository starting point. [Spec 1](001-crypto-batch-demo.md) gives the auction and public cut,
and [plan 1zzj](001zzj-leaderboard.md) gives the test-money score. Issue 494's supplied gap analysis
points to multiple books over one ledger. `crates/fbx-core/src/engine.rs` keeps spot reserves,
faucet day, and fee income inside an engine. `crates/fbx-server/src/book.rs` owns one engine and
custody state, pays a format-2 faucet claim out of the relevant houses, and journals fees to a
non-trading USDT fee account. `crates/fbx-journal/src/record.rs` checks the single book name.
Find these with `rtk proxy grep -nE 'USDT_FAUCET_MICROS|BTC_FAUCET_SATS|pub struct Funds|pub struct Engine' crates/fbx-core/src/engine.rs`
and `rtk proxy grep -nE 'struct Book|fn faucet|fn fee_ledger|names_the_book|book !=' crates/fbx-server/src/book.rs crates/fbx-journal/src/record.rs`.
The existing faucet claim and its day, asset and house limits apply across spot and options.
The standard claim is 10,000 USDT and 0.1 BTC. The USDT covers one 100 USDT short put (rule 22).
The 0.1 BTC (10,000,000 satoshis) covers 100 contracts of short calls, far above the caps of
rule 31. No option token or per-book faucet is needed.

## 2. Product and listing

1. **Contract.** European BTC call or put, cash-settled in USDT. The call is plain: no cap, no
   maximum payout within rule 37's price domain. Format 3 carries amounts as decimal strings.
   One contract is 0.001 BTC (100,000 satoshis). Quote premium in USDT per contract, one contract per lot and 0.01 USDT per premium tick (10,000 micro-USDT). Strikes and
   the index are in USDT per BTC. Use checked integers for amounts. With `S` and `K` in cents per
   BTC, one contract pays `10 × max(0, S − K)` micro-USDT for a call and `10 × max(0, K − S)` for a
   put. The premium ceiling `P` is the most a limit may name: for a put the strike value
   `K/1000` cents, for a call the underlying value `ceil(index/1000)` cents at admission (a call
   is never worth more than the BTC). A resting limit is a positive whole tick no higher than `P`.
   Zero is valid for a mark or exercise.
2. **Identity.** `btc-20270108-0800-100000-c` is the call on 8 January 2027, 08:00 UTC, strike
   100,000 USDT/BTC. The put is `btc-20270108-0800-100000-p`. Canonical decimal whole-USDT
   strikes without leading zeroes, lower-case ASCII, UTC date and time, unique immutable listing.
   A rule change for a listed payoff waits for new series. The chain and order ticket display the
   multiplier, strike, cutoff, expiry and, for each sell effect, the worst-loss cover (rule 12).
3. **Grid.** First release opens one daily call, at the fresh dual-source index rounded to the
   nearest 1,000 USDT/BTC (ties down, minimum one grid step). The full pilot opens the next daily
   and next Friday weekly expiry, deduplicated when they are the same UTC instant. At a new
   expiry's listing take the same grid centre and list centre and its adjacent grid points for
   calls and puts, omitting nonpositive strikes. For example an index of 100,400 gives 99,000,
   100,000 and 101,000. S1 listing evidence follows rule 39. Each expiry's grid stays fixed and the centre rolls with the next listing.
   Refresh the calendar after the 08:00 expiry, once it is committed and fresh input is available.
   A missing listing reference defers that listing; only expiries at least one hour away can open.
   Prefer the nearer expiry if there is room for only one complete ladder. Keep an existing weekly
   ladder when it also becomes the daily. The listing journals its index value, which is the last
   resort of rule 18.
4. **Life.** Open → fixing → settled → archived. Fixing includes a delayed expiry (rule 18, step 6).
   Stop taking new, raised or repriced orders at 07:30 UTC; cancels stay available until the last
   eligible sealed batch is resolved, then expire all remaining orders and release their holds. A
   seal must both be scheduled and be taken strictly before the cutoff using the healthy writer
   clock. A seal taken in time completes on its frozen inputs even after cutoff or restart. Cancel
   queues drain in writer order. Rule 43 specifies the S1 cutoff transaction.
   Freeze the position set after the last outcome. Settlement is due at 08:00 UTC and cannot
   precede that freeze. Archive after settlement and publication, keeping read-only history.
   A series with orders, holds, unsettled positions or a pending public close still occupies a
   slot. Cap at one until the capacity gate, then at most 12. Never remove a liability to free
   a slot. From S4, disabling admission stops new opening orders and listings, expires unsealed opening
   orders and drains sealed ones before expiring their remnants. Closing and settlement stay
   available until the last liability is gone. A reader must keep supporting the format as
   long as the journal contains it.

## 3. Trading and funds

5. **Auction.** A separate book per series. Use spec 1 rules 2, 4–5 and 8–11 for limit
   GTC/IOC, acceptance order and idempotence, queued cancels, one price per batch, maximum
   volume, resting-price improvement and reference tie-breaks. Allocate by price then oldest
   batch; pro-rate by account with largest remainders and per-series rotation. An account
   cannot cross itself in a series, including orders with different position effects. Keep
   rotation sparse. Before a tied win in that series, use the initial rotation from account
   opening as in spec 1. Client order IDs are per account and book, with the first answer
   retained through archival under the existing retention contract. Cancel-all still applies
   across that account's orders, including spot, in writer order. S1 imports the order-change parts of spec 1 rules 4–5
   for cancel only. Change price or size by cancelling and placing again. S4 adds reduce and replace.
6. **Clock.** Share the spot 500 ms UTC grid. Give each seal group a persistent distinct phase on
   that grid in a 10-second cycle. A seal group is the set of series of one expiry and right (one
   series at first); each book in it seals on that phase, in one writer transaction, so spread
   orders (rule 15) need no new phase. Spot has first dispatch priority when both are due;
   oldest pending durable work is finished before starting more. Seals and outcomes use one
   fenced writer and journal; each outcome is still one transaction. An occupied book that misses
   its slot records a reasoned skipped slot, keeps its reserves and waits for the next slot.
   Recovery coalesces consecutive missed slots of the same series and cause in a bounded range
   record. A clock fault or records outage follows spec 1. A book with no open orders (including
   queued or sealed work) has no seal or skip to append; an IOC made on an empty book still gets
   its next eligible outcome. Option work and model updates cannot block on a network read.
7. **Collar.** Use the fresh dual-source underlying of rule 16 and the model of rule 17.
   Let `R` be the model mark in cents per contract, rounded to nearest cent with ties down
   and clamped to [1, `P`] for the auction reference. Let `W = max(5, ceil(R/4))` cents,
   `L = max(1,R−W)`, `U = min(P,R+W)`. At admission reject buys above `U` and sells below `L`.
   For a sealed batch apply spec 1 price selection with frozen `R`, then hold if the result lies
   outside [L,U]; do not clip the clearing price. An absent mark refuses new orders
   and holds an occupied batch with the existing no-reference semantics. Cancels remain available.
   Journal the model version, observations, rounded mark and band used for admission and for each
   seal, with references to shared inputs where available. With `R=2.00` USDT, the band is 1.50 to
   2.50; a resting order left outside the band keeps its priority and a would-be clear outside it
   holds.
8. **Shared ledger.** Every account has one available USDT balance for spot, options and fees,
   and one BTC balance. Option order cash, position cash and option BTC cover have separately
   owned reservations within the same totals. Reserved amounts are included once in holdings. One
   writer rechecks funds and commits reserves, positions, pledges, fees and journal records
   together. No spot order can spend option collateral or option BTC cover, and no option order can
   spend spot reserves. Each account may hold both long and short lots in a series; only an
   explicit close consumes lots. No credit, no offsets except the pledges of rule 14, no early
   exercise, and no liquidation in the pilot.
9. **Acceptance reserves.** Write an immutable position effect and, for a short, its cover on each
   order. `n` is contracts, `limit` premium per contract, `K` a strike value in USDT
   (`K/1000` cents per contract), and `f` the arriving fee. A short with no cover is refused with
   the typed reason `uncovered`. Closing effects reserve only their own unencumbered lots. An open
   order cannot borrow the proceeds of another order.

   | Effect | Side | Reserve at acceptance |
   | --- | --- | --- |
   | Open long | buy | `n × limit + f` USDT |
   | Close short | buy | `n × limit + f` USDT plus `n` existing short lots; their cover stays locked |
   | Open short, BTC cover (call) | sell | `n × 100,000` satoshis of BTC (rule 13) |
   | Open short, cash cover (put) | sell | `n × K/1000` USDT, the strike value |
   | Open short, leg cover (call or put) | sell | `n` unpledged long lots of the named series, pledged, and `n × max(0, strike difference)/1000` USDT (rule 14) |
   | Close long | sell | `n` existing unpledged long lots; fee comes from proceeds |

10. **Fill and release.** For each matched contract, move the clearing premium from buy to
    sell, routing fees per rule 11. For each filled buy free the limit-minus-clear difference.
    Open-long fills create long lots. Open-short fills move their cover (BTC, cash or pledge plus
    cash) from order reserve to position reserve and create short lots. Close-long fills consume
    the reserved long lots. Close-short fills consume the reserved short lots and release exactly
    their cover into their owner's available balance and end any pledge. The buy-to-close premium
    was funded on acceptance. Filled lots use the same units whether a trade creates, transfers or
    extinguishes open interest. A partial fill leaves the corresponding limit cash, cover and
    close-lot lock for the unfilled part. Cancel or IOC expiry frees what was
    reserved for the removed lots; only the order-level cash, BTC, pledge or position-lot lock is
    freed. Position effect and cover changes require a new order. A queued cancel keeps its reserves through
    the sealed outcome. The expiry cutoff cancels order holds first; position cover remains locked
    until the settlement commits.
11. **Fees.** Apply spec 1 rule 7 with an initial fixed arriving fee of 4,000 micro-USDT
    (0.004 USDT). Charge once per arriving order that fills, independent of filled contracts and
    legs; a sell pays `min(f, fill proceeds)`. A buy pays from its fee reserve; release that
    reserve on a no-fill result, or when cancelled. The surviving part of a GTC order becomes
    passive after its first outcome and carries no fee reserve. Passive fills pay zero. The same
    non-trading USDT fee account receives all fees; there is no exercise fee or rebate.

## 3a. A seller's worst loss is known and covered

12. **Three ways, three releases.** A plain call can lose more than any premium, so the writer
    accepts a short only with a named cover that bounds the loss and is locked first. The owner
    named three ways. This table is the whole policy.

    | Way | Cover | Worst loss of the short | Release |
    | --- | --- | --- | --- |
    | Covered by BTC (rule 13) | `100,000` satoshis per call contract | The BTC itself, since a payout `0.001 × (S−K)` is less than the value `0.001 × S` of the BTC | R1, slice S1 |
    | Legging into a spread (rule 14) | A pledged long of the same expiry and right, and the strike difference in USDT | The strike difference times size, for calls and puts | R2, slice S3, needs two strikes |
    | Spread order (rule 15) | One two-leg order, both legs or neither | The same, or the net debit | R3, slice S8, after legging works |
    | Margin (rule 36) | Initial and maintenance margin | Scenario loss | Last, a separate plan |

    A short put needs no new way: it is cash-secured by its strike value (rule 9), worst loss `K`.
    Recommendation: BTC cover and legging first, because they need no new order type and no
    liquidation. Spread orders add convenience, not safety, and need the paired seal and a new
    allocation step. Margin adds default risk and stays outside the pilot (rule 35).
    The first sellers of a call are the operator bot, which holds BTC (rule 23), and any trader
    who holds BTC, for example from the faucet. A trader with a long call can sell a second call
    only from S3, when a second strike exists.
13. **Covered by BTC.** The short locks `100,000` satoshis per contract from its BTC balance. At
    expiry the exchange converts the part owed at the fixing, with a settlement house that holds
    test USDT. For each short call lot with payout `x` micro-USDT and fixing `S` cents per BTC:
    1. Round up the total BTC owed once per lot in the holder's favour, `total_sats =
       ceil(x × 10,000 / S)`. The cover suffices because the unrounded result is at most
       `100,000` and the cover is a whole number of satoshis. Release `100,000 − total_sats`.
    2. Take the cash leg first in whole micro-USDT, up to `x` and the available house float. For
       a full cash payment the house takes `total_sats`. For a partial cash payment, round that
       payment's BTC equivalent down to whole satoshis for the house. The long receives the
       remaining satoshis, `total_sats − house_sats`, in kind. The two BTC transfers spend exactly
       `total_sats` and commit with the cash payment.
    3. Golden vector for a split. Strike 100,000 and fixing 20,000,000,000 USDT/BTC owe
       19,999,900 USDT or 99,999.5 satoshis. With 9,850 USDT float, the cash and unpaid amounts
       have exact equivalents of 49.25 and 99,950.25 satoshis. Rounding both up would spend
       100,001 satoshis. The settlement pays 9,850 USDT and 99,951 satoshis to the long, gives
       49 satoshis to the house, and releases zero. Reproduce the split with
       `python3 -I -c 's=2_000_000_000_000;x=10*(s-10_000_000);f=9_850_000_000;t=-(-x*10_000//s);h=f*10_000//s;print(x,f,t,h,t-h,100_000-t,-(-f*10_000//s)-(-(x-f)*10_000//s))'`.

    Worked example. Strike 100,000, fixing 140,000, so `K = 10,000,000` and `S = 14,000,000`
    cents. `x = 10 × 4,000,000 = 40,000,000` micro-USDT (40 USDT). `sats = ceil(40,000,000 ×
    10,000 / 14,000,000) = ceil(28,571.43) = 28,572`; the house takes 28,572 satoshis, worth
    40.0008 USDT at the fixing, and pays 40.000 USDT; the short is returned 71,428 satoshis.
    Float rule. The house is funded with test USDT by the operator. Admission of a covered
    short is refused with `house_float` unless the house float is at least the total covered
    contracts of the series (with this order) times `0.001 × 3 × index` (rule 38). A fixing above three
    times the listing index in one day is not expected. If the float still runs short, apply the
    cash and in-kind split above. Every long is paid in full in value and nothing waits. The
    house keeps no risk beyond test money. The real-money gate (rule 35) forbids it.
14. **Legging.** A short call or put is accepted when the account holds, unpledged, at least `n`
    long lots of another series of the same expiry and right, named as the cover. The order
    pledges those lots. A pledged long cannot be sold, closed or transferred apart from its short;
    a close-long order on it is refused with `pledged`. It is released when the short lot is
    closed, in the same transaction, or at settlement. Cash cover is the loss the pair can
    suffer, `n × d`:

    | Short | Cover long | Pair loss `d` per contract | Reserve |
    | --- | --- | --- | --- |
    | call, strike `K1` | call, strike `K2 > K1` | at most `K2 − K1` (a call spread) | `(K2−K1)/1000` USDT |
    | call, strike `K1` | call, strike `K2 < K1` | none: the long pays at least what the short owes | zero |
    | put, strike `K1` | put, strike `K2 < K1` | at most `K1 − K2` | `(K1−K2)/1000` USDT |
    | put, strike `K1` | put, strike `K2 > K1` | none | zero |

    The first and third rows are the owner's rule (higher strike for a call, lower for a put). The
    second and fourth rows are the same idea with the long on the safe side, and cost no cash.
    Proof for the first row: the short owes `max(0, S−K1)` and the long pays `max(0, S−K2)`, so the
    pair owes `min(max(0, S−K1), K2−K1)`, never more than the reserve. At settlement the
    transaction nets each pair: the long's payout is applied to the short's obligation first, then
    the short's cash cover, so a pair is solvent at every fixing, including one far above `K2`.
    The long can not lapse apart: exercise is automatic, so both sides settle together. A put pair
    is the mirror. Several shorts may not pledge one lot twice. The check at acceptance, the
    pledge and the reserve are one writer step.
15. **Spread orders (R3).** A vertical spread is one order with two legs of the same expiry and
    right, a buy leg and a sell leg in two series of one seal group, equal size, and a net limit
    `d` per contract: debit up to `d` (pay) or credit at least `c` (receive). Method, chosen
    because it keeps one price a batch per series and is bounded:
    1. Entry. The order is one record with one client ID. It rests in the group's spread queue,
       not in either book's depth, and cannot be filled in part by leg. Cancel removes both legs.
    2. Seal. The group seals once (rule 6). Each series first clears its simple orders alone with
       spec 1, so every series keeps its own single price `p1`, `p2` and volume.
    3. Leg in. In priority order, a spread is eligible when its net limit holds at those prices:
       `p_buy − p_sell ≤ d`. It fills `x = min(size, surplus_buy_series, surplus_sell_series)`
       contracts, where a series' surplus is the volume at its clearing price that the simple pass
       did not fill (the rationed side). Both legs fill `x` at `p1` and `p2` or neither fills.
       A series that did not clear gives no price and its spreads wait.
    4. Allocation. Surplus is given to spreads by better net price, then older batch, then pro rata
       by account with largest remainders and the pair's rotation. A spread leg takes the matching
       surplus orders of the leg's series in that series' own priority. One surplus is never used
       twice: spreads take it one at a time.
    5. Reserve. A debit spread (long the lower call or higher put) reserves `n × d + f`, and its pair
       is a zero-loss legged pair. A credit spread reserves `n × (strike difference − c)/1000 + f`
       USDT, the strike difference less the net credit at the limit; on fill the credit arrives and
       the pair's full strike-difference cover is locked, so the pair equals rule 14's first or
       third row. Better net prices release the difference. After a fill the lots are paired by the
       same pledge as rule 14.
    6. Public. The public sees only each leg's ordinary clear (flagged as part of a spread) and,
       after a public outcome, aggregated spread depth by pair and net price. Unsealed spreads, IDs
       and accounts are never public.
    7. Cost. Seven rows per filled spread: spread fill, two leg fills, two positions, one pairing,
       one balance. At most 8 resting spreads per group, 2 per account per group (rule 31).
    The method gives spreads no say in the price. They trade only against orders that the simple
    pass left over, as Cboe complex orders do when they leg into the simple book. The
    joint uniform-price clearing of Müller and Pokutta would lift the fill rate, and would let one
    spread move two prices. It waits for evidence that spreads fill too rarely.

## 4. Reference, mark and expiration

16. **Outside input.** Use timestamped best bid and offer for BTC-USDT from Coinbase Exchange
    level 1 and OKX spot ticker, the two primary sources, fetched independently over TLS in the
    background. Kraken and Bitstamp tickers are two extra sources for rule 18, step 3, handled the
    same way. Use the newest observation from each source available as of the evaluation instant,
    using exchange timestamp and capture order to break ties and ignoring out-of-order data.
    Require positive uncrossed quotes, positive quoted sizes, trading mode (from source market
    status if needed), source times no later than the evaluation instant and no older than 10
    seconds, and a healthy local clock. Reject both primaries if
    `abs(mid1−mid2)/min(mid1,mid2) > 0.005`. The dual-source index is the mean of the two mids
    rounded down to cents per BTC. Apply the comparison to exact decimal values before rounding.
    Spot's last trade, option trade prices and the bot never enter the index. Store source ID, bid,
    ask, provider time, receipt time and sequence where available, or a typed
    missing/stale/diverged status, for all four sources at each minute. Prove source availability
    and timestamps before pilot activation with captured fixtures from the public feeds, including
    an outage and divergent quotes.
    [Coinbase level 1](https://docs.cdp.coinbase.com/api-reference/exchange-api/rest-api/products/get-product-book)
    and [OKX spot ticker](https://www.okx.com/docs-v5/en/#order-book-trading-market-data-get-ticker).
17. **Mark.** Use Black–Scholes with zero carry and rate, ACT/365 UTC time to expiry and the
    dual-source index, for plain calls and puts. Multiply the per-BTC value by 0.001. For
    volatility use the square root of mean squared consecutive valid one-minute log returns in the
    previous 24 hours, annualised by `sqrt(365 × 24 × 60)`. Use only adjacent minute slots; with at
    least 720 such returns clamp volatility to 30–200% annualised. Otherwise use a disclosed 70%
    starting value. Quantise the mark to premium ticks (nearest, ties down) in [0, `P`]. Version
    the numerical method and pin cross-platform rounding vectors at band boundaries; the writer's
    balance calculations use integer premium and payout only. Publish the model mark and delta,
    gamma, theta per day and vega per volatility point per contract, with input volatility,
    timestamp, version and quality. Mark and greeks come from the same outside input, never from
    orders. The public mark updates from the journaled minute index and the latest public seal mark
    is identified separately. From cutoff through resolution the last available mark is labelled
    fixing and excluded from ranking samples. On a stale or divergent minute omit the current mark
    and retain the last valid value as stale for display. Publish IV from the latest public clearing
    premium using the underlying and time of that clear. Solve the vanilla model only if the price
    is strictly between its no-arbitrage bounds and the solution is in (0,500%] annualised.
    Do not infer IV from bid and ask, label IV as historical if from an older public clear, and
    omit it in fixing or on terminal series.
18. **Settlement price: a ladder that always ends in a price.** Rule 42 pins S1's subset. For expiry `E` the fixing uses 30
    once-per-minute slots at the midpoint of each UTC minute in `[E−30 min, E)`, shared by all
    expiring series and the daily contest. At the slot use rule 16 with observations received by
    that instant; the writer may commit later. Record one sample or a typed gap per slot, for each
    source. Samples cannot be replaced by late quotes, shifted timestamps or a fresh fetch on
    restart. Anchor `A` is the newest dual-source index value, at or before the slot, from the
    minute samples (the listing's own value counts). The writer tries the steps in order and takes
    the first that passes. All steps use journaled evidence, so replay picks the same step.

    | Step | Condition | Time bound | Manipulation defence |
    | --- | --- | --- | --- |
    | 1. Dual window | At least 27 of 30 slots dual-valid, no run of more than two gaps. Fix is the mean of valid slot indices, rounded down to cents. | The window | Two independent sources agree within 0.5% in every slot |
    | 2. One primary | Per slot: the dual value if valid, else the one fresh primary mid (the other stale or absent); if both are fresh but diverge, the mid nearer to `A`. At least 27 slots, no run of more than two. | The window; `A` not older than 1 hour at the slot | Every single-source value within 2% of `A`, else it is a gap |
    | 3. Extra sources | As step 2, and Kraken and Bitstamp mids count: the slot takes the median of the fresh mids within 2% of `A`. At least 20 slots, no run of more than five. | The window; the same `A` bound | Median of several outside sources; the same 2% bound |
    | 4. Last good outside value | The fix is `A` at `E` | `A` not older than 2 hours | Outside data only, exchange activity never enters |
    | 5. Exchange clears | Median of the spot batch clearing prices in the window, clamped to `A ± 3%`. At least 5 batches with fills, at least 5 distinct accounts on the fills, no account on the fills of more than half of the batches; operator accounts and linked groups excluded | `A` between 2 and 24 hours old | Issue 294 notes two accounts can move the reference by trading with each other, so distance is capped from outside value and distinct accounts are required |
    | 6. Delayed expiry | The series stays closed to new orders. Each minute after `E` the newest 30 slots are tested as step 1. The first pass is the fix. | Up to `E` plus 6 hours | As step 1 |
    | 7. Last good value | `A` whatever its age. At worst it is the listing's own journaled index, which always exists. | After `E` plus 6 hours, or when `A` is older than 24 hours and step 6 has not passed | Outside data only |

    Every expiry therefore settles, including zero payouts when the call expires at or out of the money. Step 5 is the only place the
    exchange's own prices enter, and only with its limits. The fixing record holds the step used,
    the reason each earlier step failed, the slot evidence and the value; the page and
    `/v1/options/settlements` show the step (rule 29). When the daily contest is enabled, publish
    the same fixing even on a day without an option expiry. A missing writer at expiry delays
    resolution; it cannot shift the window. Examples at strike 100,000 (put pays `0.001 × (K−S)`):
    30 dual slots at 80,000 give step 1 and 20.000 USDT. OKX stale for three consecutive minutes
    with Coinbase fresh and near `A` gives step 2 and a normal fix. Both primaries missing for the
    whole window, `A` = 79,900 from 40 minutes ago, gives step 4 and a 20.100 USDT put payout.
19. **Exercise and payout.** After the expiry clock and the drains in rule 4, fix all series at that
    expiry with the same immutable evidence and fixing ID. For each series calculate its integer
    cash per contract with rule 1. Automatically exercise all positive-payout long lots and assign
    all corresponding short lots. Pay from each short's locked cover, pooled only in the atomic
    settlement calculation: pledged pairs net per rule 14, BTC cover converts per rule 13. Credit
    each long the cash and BTC legs of rule 44 in S1. Release unused cover and zero the
    positions, pledges and locks in the same transaction. Zero payout closes at or out of the money without exercise.
    No discretionary exercise. Report fully paid after the archive-confirmed public cut, with the
    step of rule 18. Distinguish expired worthless from paid.
20. **Records and proof.** S1 uses the record inventory in section 11. The full release adds
    versioned index samples and gaps for all four sources; book-keyed orders, holds, seals, skips, outcomes, fills, position changes,
    pledges and balances; fixing with step, slot evidence, validity mask and reasons; and one
    settlement transaction per series with a summary, each account's exercise, assignment, BTC
    conversion and expiry and the resulting balances. Settlement keys are the immutable series IDs;
    chain position identifies the one outcome. No second fixing for an expiry and no second
    settlement for a series. Keep the per-series public cut behind the entire settlement
    transaction and report an expiry-wide state until all its series are published. A restart after
    fixing or after commit-before-reply resumes the remaining units without re-debiting. If the
    records or lease are unavailable, expose pending, keep reserves and finish after recovery. No
    live feed calls on replay.
21. **Verifier.** Replay the accepted reserve, pledge and position-lot checks, price, fills, fee
    movements and cutoff; reproduce the fixing step, payoffs, BTC conversions, residue release and
    positions from journaled integers. Check both sides have equal total lots before and after
    every fill; per-account and per-series reserved cash, BTC, pledges and locked lots are exact
    and nonnegative. Conservation is the sum of available, reserved and held USDT, and of BTC,
    across users, houses (including the settlement house) and fee ledger, counting each once.
    Premium, exercise and conversion are transfers; fees increase the fee ledger by the total
    debited, and neither changes total USDT or BTC. The verifier checks ordering, evidence and
    completeness, independent of the live writer's stored balances. Raw quote evidence explains the
    venue's decision; it cannot prove an outside publication was authentic or complete. Include
    one vector per active ladder step, with the failure reason for each earlier step, plus from S2 a
    walked-price vector for step 5, changed price or amount, wrong series, duplicate and restart
    across snapshot and generation cases. A correction triggers the existing integrity incident
    process; emitted exercise records are never overwritten.
22. **Worked cash cases.** Each row is a change from before the opening order through settlement.
    Both orders arrive and fill one contract at premium 3.00 (call) or 4.00 (put). Strike 100,000
    USDT/BTC. At 140,000 the call pays 40 USDT. At 80,000 the put pays 20 USDT.

    | Position | Cash locked at order | Cash premium net of fee | Expiry transfer | Cover returned | Change in owned USDT |
    | --- | ---: | ---: | ---: | ---: | ---: |
    | Long call | 3.004 | −3.004 | +40.000 | 0 | +36.996 |
    | Short call, legged to a long at 110,000 | 10.000 | +2.996 | −40.000 (10 cash and 30 from the paired long) | 0 | −37.004 |
    | Long put | 4.004 | −4.004 | +20.000 | 0 | +15.996 |
    | Short put, cash cover | 100.000 | +3.996 | −20.000 | 80.000 | −16.004 |

    The legged short's pair owes at most 10; its long at 110,000 pays 30 into the pair, and the
    same account's separate long-leg price is not in the row. The BTC-covered short call (rule 13)
    locks 100,000 satoshis, receives +2.996 USDT, gives 28,572 satoshis to the house at 140,000,
    gets 71,428 back, and the long receives the same +40.000 as in the table. Each pair plus 0.008
    USDT to the fee ledger sums to zero. Releases move owned funds within a balance and never count
    as profit. At a fix of exactly 100,000 both series pay zero and return all their cover. A
    fixing with 30 valid samples at 80,000 gives a 20 USDT put payout. With three consecutive gaps
    in one primary, the put still pays 20 USDT at step 2; with both primaries gone, rule 18's
    examples apply. For a partial call fill, reserve 6.404 for a two-lot buy limit 3.20, fill one
    at 3.00, then hold 3.20 for the passive remainder and release 0.20. Cancel returns 3.20. A
    two-lot opening short put with 200 locked moves 100 to position cover and keeps 100 for the
    order, then releases 100 on cancel. Neither can spend the other's reserve through spot. To
    close the surviving call, the short buys with limit 4.00 and reserves 4.004 in free USDT plus
    its short lot. The long locks its one lot to sell. The close at 4.00 consumes both lots and
    releases the short's cover only at commit. A second close of either locked lot is refused. The
    checked trade ledger must reconcile through restart.

## 5. Liquidity and the game

23. **Operator quote.** Use a marked, prefunded test account on the same API, with all normal
    reserves and fee/priority rules. It holds BTC and sells only covered calls (rule 13) and
    cash-secured puts; it never leaves a short uncovered. Start with one contract per quote and
    half-spread `max(0.05 USDT, ceil(0.20 × mark to the tick))`, rounding bid down and ask up.
    Quote inside the admission band; withdraw a side that would be outside the band, at zero,
    crossing the bot's own quote, or above `P`. Prefer inventory-closing size before adding
    exposure; cap gross at two contracts per series, 0.01 BTC of option cover and 250 USDT of cash
    cover in total, including pending orders and excluding earned premium. Use short-lived GTC
    quotes with a journaled lifetime through at most two eligible seals. Reprice on fresh inputs,
    cancel on a stale, fallback-volatility or divergent input, and suppress placement until a
    queued cancel is confirmed. The writer expires old quotes even if the bot dies. The operator
    can suspend bot quoting, and the suspension is public. The bot sees the same public outcomes as
    other traders, and marks and fixings use outside inputs. Mark its quotes as operator activity in
    aggregate statistics. Report spread, participation, expired quotes and outstanding cover.
24. **Leaderboard marks.** At the existing public watermark of plan 1zzj, add
    `sum((long − short) × mark)` to held value in USDT. Cover remains in held balances; premiums
    and fees are already in balances. On settlement the mark term disappears as payout moves cash.
    Use the same historical mark cut for period start, return and drawdown. At new marks with
    exposure and no usable mark report incomplete and withhold ranking samples until a fresh mark
    or settlement. Example, the call pair of rule 22 at a 5 USDT mark has +1.996 and −2.004 USDT
    P&L before expiry; the fees are the difference.
25. **Weekly options league.** Start and end Monday at 00:00 UTC. Use weekly net premium and
    exercise cash flows after fees plus the change in signed option mark value; spot revaluation
    never enters the league score. Compute percentage return on the group's starting total test
    equity plus in-period faucet value, with positive denominator required. Require options fills
    on two distinct UTC days, count distinct filled batches for activity and break equal returns by
    lower option P&L drawdown then shared rank. Suppress a final score if the endpoint marks are
    missing. Every expiry settles, so no week is voided; a week with an expiry settled at ladder
    step 5, 6 or 7 is marked so on the page. Publish no payout and no resets to cash balances.
26. **Call the close.** One verified opt-in forecast per linked group each UTC day, in cents per
    BTC, submitted before 07:30. A sealed entry is immutable; repeated requests return the first
    entry. Show guesses only once entries close. Rank by smallest absolute distance to that day's
    fixing, with shared ties. The fixing always exists; a day settled at step 4 to 7 is scored and
    marked with its step, and a delayed day scores when the fixing arrives. The contest never
    changes cash, ranks in the options league, or the fixing. Example, guesses of 80,250 and
    79,750 tie at a fix of 80,000.
27. **Abuse controls.** Reuse the competition mailbox, network, restricted key, faucet quota,
    hidden-name and linked group rules of plan 1zzj with its operator review and unlink workflow.
    Link holdings and standings across the week at both ends. On linked guesses keep the earliest
    entry. Exclude operator accounts and mixed operator groups from ranking. Use each seal's option
    mark in the existing rule for concentrated two-party execution profit; combine linked
    counterparties before attribution, keep losses and fees and withhold suspect results for
    review with reasons. Distinct batch count and rank eligibility give no reward for order
    splitting, wash volume or cancel spam. Record entry time and policy version, publish handles
    only, and keep private linking evidence private. Use no real prizes. Separate identities can
    still coordinate, and shared networks can link legitimate users; report both in review.

## 6. Public and private data

28. **Public cut.** Use spec 1 rule 13 and [public market data](001zzi-public-market-data.md).
    Publish the aggregate resting depth after a public outcome, plus clears, price, size,
    timestamps and public batch IDs. Use the last archive-confirmed outcome for that book; an open
    batch's orders, indicative price, imbalance and changes are never public. Before the first
    outcome return empty lists. Include next eligible seal time, last public outcome watermark and
    state, stale mark status and fixing/settlement metadata, including the ladder step. Marks and
    analytics that update without a trade use public index inputs only. Use no public account IDs,
    per-account positions, pledges or order IDs.
29. **Routes.** Signed requests and session/CSRF follow the existing API. Prices and money in
    responses are decimal strings in named units, count in contracts, and every answer has the
    existing watermark and generation. Use exclusive journal cursors for history and archived
    series and bound page sizes per existing conventions. Without options enabled or any retained
    option state, return 404. While draining, keep reads, cancels and close orders available and
    disallow opening orders. Publish typed reasons for capacity, no reference, cutoff,
    over-reserve, stale positions, `uncovered`, `pledged` and `house_float`. A missing known fixing
    is pending (with its ladder step so far), distinct from 404.

    | Route | Who | Answer or action |
    | --- | --- | --- |
    | `GET /v1/options/series` | anyone | Chain by expiry, strike and right; expiry/status filters and paged archive; terms, mark, greeks and IV status |
    | `GET /v1/options/series/{series}/book` | anyone | Resting depth and public outcome |
    | `GET /v1/options/series/{series}/trades` | anyone | Paged public clears for the series |
    | `GET /v1/options/positions` | read | Own long/short lots, pledges, cover locks, mark and as-of cut |
    | `GET /v1/options/exercises` | read | Own paid or received amounts, BTC conversions, released cover and worthless expiries |
    | `GET /v1/options/settlements` | anyone | Paged fixing and settlement summaries with ladder step, coverage, payout per contract and evidence reference |
    | `GET /v1/options/orders/open` | read | Own order effects, covers, remaining contracts, batch state and holds |
    | `POST /v1/options/orders` | trade | Series, client ID, effect, cover, limit, contracts and TIF |
    | `POST /v1/options/orders/{id}/cancel` | trade | Cancel or queue a cancel by journal-unique order ID |
    | `POST /v1/options/orders/{id}/modify` | trade | S4: reduce and replace with expected remaining size |
    | `POST /v1/options/spreads` | trade | R3 only: two legs, net limit, contracts and TIF; the same modify and cancel routes apply |

30. **Surfaces.** Keep OpenAPI, public CORS, reference docs and `llms.txt` in sync with enabled
    routes and document covers, cutoff and the settlement ladder. MCP exposes `list_option_series`,
    `get_option_book`, `get_option_trades`, `get_option_settlements`, `get_option_positions`,
    `get_option_exercises`, and signed place/modify/cancel/list tools over these same routes. The
    Market page adds Options with an expiry picker and a chain with calls and puts either side of
    the strike, collapsing to right tabs on a phone. Show resting bid/ask, clear, mark, delta and
    model vol; details show greeks/IV, the worst-loss cover preview of rule 12 and fixing status
    with the ladder step. Signed-in traders can place, cancel and see settlement in the same
    journey. Signed-out visitors can see the chain and the test-money sign-up path.

## 7. Capacity and format

31. **Initial caps.** One series, 16 open orders per series (sealed included), 4 per account per
    series and 16 option orders per account across the pilot, in addition to existing exchange-wide
    limits. Allow at most 32 distinct accounts per series across positions and open orders
    together. Cap at 8 gross contracts per account/series including outstanding open orders;
    closing need not consume new gross allowance. Cap covered short contracts at 32 per series
    (the house float of rule 13 is sized on it). For R3, at most 8 resting spreads per seal group
    and 2 per account per group. Make every cap check in writer order; release a slot on fill,
    cancel or settlement as appropriate. No unbounded scans during a seal; expire and settle only
    the bounded set for that series. Keep the request limiter and use existing retention for
    historical orders.
32. **Growth.** Plain one-seal/one-outcome at 500 ms adds 345,600 rows/day per series even when
    empty, or 4,147,200 for 12. At one slot per 10 seconds this falls to 17,280/day per
    continuously occupied series or 207,360 for 12, before orders, money and recovery events.
    Entirely empty books write zero batch rows, and the shared sampling adds up to 1,440 rows/day
    per source set, including invalid minute observations. List, cutoff, fixing and exercise add
    bounded records per expiry; a delayed expiry adds at most 360 minute samples. At 550 bytes/row
    as a heap sizing illustration ([plan 1zm](001zm-bounded-start-statements.md)), 17,280 rows cost
    about 9.5 MB/day, 207,360 about 114 MB/day. For a deliberately heavy sizing case allow six
    extra outcome rows per open order (fill, position, rotation, expiry, fee release and balance),
    plus one fee-ledger row per batch. With 16 orders, this budgets 99 rows per occupied slot
    including seal and outcome, or 855,360 rows/day for one constantly full book. Spread fills add
    at most 56 rows to one occupied slot (8 spreads times 7 rows). Count requests, queued changes,
    listing and expiry records separately. Require the format review and rehearsal to validate the
    row budget and measure actual bytes including indexes, archive and retained history. Reproduce
    the row arithmetic with
    `python3 -I -c 'd=86400; print(4*d,48*d,2*d//10,24*d//10,d//60,(2+6*16+1)*d//10,8*7)'`.
33. **Gate.** The permitted capacity is one until measured, with no promise that the host
    sustains even one until checked. Use the [#375 plan](001zy-settlement-within-the-writer-bound.md)
    and `crates/fbx-server/examples/outcome_commit.rs` as the baseline. Test 0, 1, 2, 6 and 12 on a
    pilot-shaped rig with the actual spot cap, grown journal, production fsync and lease settings.
    The rung of two is the one that unlocks legging (S3). Fill a full option book at distinct
    prices and with partial IOC fills, align option work with a busy spot seal, settle an entire
    expiry with the caps full, and repeat with archive lag, restart and a missing feed. Also
    measure a settlement that walks the ladder to step 6 and 7, and a settlement with every covered
    short converted. Measure rows/bytes/day, memory, cold start, and time from scheduled seal to
    commit for spot and options, including queue wait. Require no extra spot skips in steady load,
    p99 option slot to commit below 500 ms under steady mixed load, no append beyond half the
    existing 2 s transaction limit in the rehearsal, all expiries paid once and existing recovery
    budgets met. Require enough measured disk headroom for at least seven days of that traffic
    under the current retention policy. Use the largest passing rung for admission, lower limits on
    further listings if headroom falls and keep working off outstanding cover. Bandwidth benchmarks
    on a test DB alone do not establish pilot capacity. Add a repeatable `options_capacity` example
    by extending the existing harness; its eventual command is
    `cargo +1.96.0 run --release --locked -p fbx-server --example options_capacity -- 0 1 2 6 12`
    with the disposable pilot-shaped fixture, no change to `crates/fbx-budget` bounds.
34. **Engine and record contract.** Extract one writer-owned ledger for USDT, BTC and the fee
    account, and keep small book engines with per-series effect, cover and reservation hooks.
    Preserve spec 1's allocation core and spot units, explicit idempotent request scope,
    publication cut and one journal/lease. Plan record format 3 and snapshot encoding 6.
    Replace the single-book assumption with a typed book ID on book-scoped records, a listing
    registry and schedule/phase state. Cover options terms, fixed samples for four sources and
    skipped ranges, option reserves, BTC cover, pledges, pairings, positions, the fixing step and
    exercise and conversion records. Pin the bytes of book-keyed seal commitments, new record kinds
    and state encodings in their own reviewed format work. Update append validation and vectors in
    `fbx-io`, reader/walk and format checks in `fbx-journal`, snapshot/replay in `fbx-server`, and
    `fbx-verifier`, segment/recovery tools, history and read models. Preserve old format and
    snapshot reads. Existing faucet accounts and balances carry forward on the pilot. Rehearse the
    forward format switch from the pilot's current format and snapshot on a disposable copy. The
    terms explicitly opt in and the reader floor rises before the first new record. Refuse old
    readers at the new floor. No sharding or chunked series outcome in the pilot.

## 8. Build slices

Each release is opt-in on a faucet-only exchange. Use test/check commits that fail first,
implementation commits separately, and wrong builds, adversarial review and a production-shaped
rehearsal for the money and journal paths. Names below are acceptance cases for the builders.

| Slice | Release | Acceptance |
| --- | --- | --- |
| S1, one tradable plain call | R1: one daily call on the test pilot plus minimal order, book, position and settlement API/docs. Sellers hold BTC (rule 13), including the settlement house. Ladder steps 1, 2, 4, 6 and 7. Implement only the common ledger path, one book, the dual-source index, cutoff and atomic settlement. | `test_pilot_one_call_trades_and_settles_once`: two faucet accounts, one holding BTC; the BTC holder sells a call with 100,000 satoshis locked, the other buys at 3; spot cannot spend the cover; restart after fixing; settle at 140,000 with 28,572 satoshis to the house and 40 USDT to the long exactly as rules 13 and 22; verify independently and read the public trade. Repeat with OKX gone for the whole window (step 4 or 7) and with the switch off on non-test terms. |
| S2, complete ladder | Steps 3 and 5 of rule 18: Kraken and Bitstamp samples, and the exchange-clears step with its distinct-account and clamp rules. | `ladder_steps_one_to_seven_each_settle_once`: one vector per step; a walked price from two accounts stays within 3% of the anchor; every vector settles and the page shows its step. |
| S3, puts, second strike, legging, daily and weekly chain | R2: puts, the rolling capacity-gated grid with archived series and per-series cursors, and rule 14 pledges. | `legged_call_pair_is_solvent_at_every_fixing`: sell a call at 100,000 pledging a long at 110,000, reserve 10 USDT, refuse selling the pledged long, settle at 95,000, 105,000 and 140,000, and pay exactly as the pair rule. One Friday ladder serves both schedules. Run rule 33 at rung 2 before enabling. |
| S4, trader surfaces and order changes | Complete rule 29, with option reduce and replace, expected remaining size in the queue and explicit refusals citing target order and queued record. Live admission control, Market, OpenAPI, docs, `llms.txt`, CORS and MCP. | `option_chain_shows_only_public_outcomes_and_my_exercise`: signed out, an order in the open batch never appears; signed in, place, see, cancel, exercise, and reconcile on a phone and through the MCP read tools. |
| S5, operator quotes | Add the model bot with cover, age and crowding limits. | `bot_expires_quotes_on_stale_input_and_respects_cover_risk`: a valid wide one-lot covered quote fills; a stale or killed bot leaves no long-lived quotes and never exceeds its cover limits. |
| S6, options P&L | Add journal-cut mark valuation to the existing board. | `options_mark_to_fix_does_not_double_count_cover`: rule 24 matches before the fix and rule 22 afterwards without double-counting premium, payout or cover. An invalid mark with exposure withholds a rank sample. |
| S7, weekly league and call the close | Add UTC weeks, rule 27 ranking controls, and the daily forecast without prizes. | `weekly_option_league_scores_linked_traders_once` and `daily_forecast_closes_before_fixing_and_ties`: linked wash fills cannot create two ranks; a retry repeats the first guess; a post-cutoff guess is refused; a fallback day is scored and labelled. |
| S8, spread orders | R3: rule 15 on one seal group, after S3 has run for a week on the pilot. | `credit_spread_fills_both_legs_or_neither_at_one_price`: a call credit spread reserves strike difference less credit, fills on the surplus of two series at their single clearing prices, leaves each series at one price, rests on a missing surplus and cancels both legs. |

S1 starts with a separately reviewed, independently releasable format slice (rule 34) before
enabling the trading part. Reader and append fixtures accept the pinned option format, old spot
lines and snapshots replay as before, a wrong book or truncated expiry is rejected, and an older
reader fails closed at the new format. That format release emits no option records. The first
feature release enables the complete S1 journey. Split the shared-ledger refactor from option
activation under the same S1 release gate if review needs a separate spot-only proof. For the
implemented S1 acceptance and independent replay, add integration targets `options_pilot` in
`fbx-server` and `options_expiry` in `fbx-verifier`; run
`cargo +1.96.0 test --locked -p fbx-server --test options_pilot` and
`cargo +1.96.0 test --locked -p fbx-verifier --test options_expiry` in the wrapper's disposable DB
and object store environment. The review walks place, see, cancel, restart, reconcile, and checks
wrong builds that reserve after fill, change the fixing window on restart, publish part of a cash
settlement, or round the BTC conversion down.

### S1 shared ledger plan

Extract the account balances, faucet day, custody freeze and USDT fee account into one ledger
owned by the writer's engine. Keep spot orders, client answers, seals and rotation in spot book
state. Join the two when reading or writing the existing snapshot encodings. Spot still uses
the same journal transactions, units and reserve and fee rules.

Run `cargo +1.96.0 test --locked -p fbx-core --test engine spot_ledger_preserves_reserves_and_fees_through_restore`
before and after the extraction. The test places a buy and a sell, seals, queues a cancel,
restores, partially fills and reconciles both assets and the fee account. Run the existing
`cargo +1.96.0 test --locked -p fbx-server --lib` and
`cargo +1.96.0 test --locked -p fbx-server --test writer` in the disposable records
environment to check the journal, snapshot bytes and restart. Compare the base and the
extraction with `check/outcome_commit.sh 190` as the spot baseline for the writer-bound plan.

### Format slice plan

Format 3 keeps the format-2 spot and custody shapes. Its `format_upgrade` names a format-2
parent and settlement house, and starts a generation with inherited terms. It is the only
start record of a format-3 generation, whatever the generation later holds (rule 46). The format-3 kinds use typed series
IDs and the record envelope versions their shapes. Shared observations and fixing use a UTC
instant instead of a series ID. Option prices, balances, premiums, fees, covers, quantities
and settlement amounts use canonical decimal strings in named units, with the same unsigned
wide integer representation used for custody amounts. Exact bid and ask observations keep
their decimal fractions. Record references, versions, phases, masks and ladder steps keep
their integer representation. Decimal strings carry the full amount without the JSON
safe-integer ceiling. Rule 37 bounds prices for arithmetic. Pin the wire shapes and the
option book's seal preimage in golden vectors.
Use the same sorted JSON record envelope and the existing fixed-width book field in seal
commitments. The format-3 snapshot record names encoding 6, the single snapshot of every
format-3 generation (rule 48). The writer's encoding-6 option state and replay of option
economics arrive with S1, when there is option state to restore.

The existing exchange starts from its latest usable snapshot and replays the tail. The
additive V27 migration installs private `public.fbx_append_format_3_s1(bigint, text[])`.
Applied V25 and V26 checksums continue to match. S1 uses V27 for every format-3 append, including
the leased deadline path. Before activation, (c) grants only the V27 entry point and raises
the floor above 27 with a release that knows that floor. The previous release can resume
on the migrated schema while format 2 is active.

The format and compatibility fixtures run with
`cargo +1.96.0 test --locked -p fbx-journal -p fbx-io -p fbx-server -p fbx-verifier`
in the disposable wrapper environment. On the hosted rehearsal runner,
`python3 -I check/upgrade_rehearsal.py --rollback --from "$FBX_UPGRADE_FROM"`
checks both restart directions on a disposable format-2 journal. It uses rail-free terms and
two signed test faucet seeds so the same order and account checks run in both directions.
It checks for format drift and measures availability against the existing start bound.
The large-journal check is
`cargo +1.96.0 test --locked -p fbx-api --test http read_journal::`.
The format review consulted [RFC 8259 section 6](https://www.rfc-editor.org/rfc/rfc8259#section-6),
[Serde field attributes](https://serde.rs/field-attrs.html) and
[PostgreSQL 17 function permissions](https://www.postgresql.org/docs/17/sql-createfunction.html)
for the decimal strings, tagged bodies and additive append entry point. The fixture uses
[OpenSSL pkeyutl](https://docs.openssl.org/3.0/man1/openssl-pkeyutl/) for standard Ed25519 signing.

## 9. Before real money and later margin

35. **Real-money gate.** A separate owner-approved product plan must cover jurisdiction and market
    admission, the derivative agreement and cash-settlement disclosures, benchmark permissions and
    operating oversight. Require a robust independent multi-venue benchmark with a pre-agreed
    same-window fallback and audited price-dispute process. The pilot's ladder (rule 18) is a
    starting point; a governed fixing with suspended exercise pending resolution replaces steps 5
    to 7. Replace the funded test-money settlement house with a real counterparty or in-kind BTC
    settlement. Prove custody and USDT reconciliations, solvency and withdrawal isolation, stress,
    default handling, operator separation and surveillance, failover and recovery against the live
    liabilities. Get a separate sign-off on tick policy, bot funding, and the measured host limits.
    Isolate game rankings from real funds. Start real market design with full cover and no
    leverage.
36. **Margin (last release, outline only).** Naked short options with initial and maintenance
    margin, after R1 to R3. References: [OCC TIMS](https://www.theocc.com/getcontentasset/d0a290ae-91bb-449c-b8c6-fb61b87de814/dfc3d011-8f63-43f6-9ed8-4b444333a1d0/pfmi-disclosures-marked.pdf),
    the [Cboe margin manual](https://cdn.cboe.com/resources/membership/Margin_Manual.pdf) and
    [Cboe portfolio margin](https://www.cboe.com/us/options/portfolio_margining_rules). Follow
    TIMS-style scenario repricing across price and IV shocks, including gap and liquidity add-ons,
    concentration floors and collateral haircuts. Initial margin reserves for orders and positions;
    maintenance is the trigger for freezing increases, cancelling risk-increasing orders and
    running the account through a bounded risk-reducing liquidation auction. Journal the inputs,
    maintenance breach, liquidation choice and fills. A failed auction needs a funded default
    waterfall, stop rules and an independently reviewed no-unfunded-loss argument before any
    launch. Acceptance in a separate test-only slice: portfolios with an offset require less margin
    only where all stress scenarios pass; a price gap with no bidders takes the funded fallback
    without duplicate debits on restart. No margin or liquidation code is required for S1 to S8.

## 10. Decisions that change what a seller can lose or a holder can receive

- Price domain (37): a fixing of 100000000000000 cents is valid and 100000000000001 is a gap.
- Funding and admission (38): fund 10,000 USDT through the faucet. Two shorts at index 120,000 require 720 USDT available even if listed at 100,000.
- Locks and fills (40): closing one contract from opening lots 11 and 18 retires 11 first. Surviving ordinals keep their settlement priority.
- Quote selection (41): the 07:29:30 mark lasts to 07:30:30 exclusive. A sealed [15,27] collar holds a clearing candidate of 28 ticks.
- Fixing (42): equidistant 99,700 and 100,300 mids take the Coinbase mid. A passing 14:00 window wins over the fallback.
- Cutoff (43): a 07:29:50 seal taken before 07:30 still fills. A residual IOC expires before its queued cancel, and the filled contract keeps cover.
- Settlement (44): 10,000 USDT for two 10,000 USDT claims goes to the earlier long, and the later long gets 99,010 sats.

## 11. S1 replay plan

37. **Arithmetic domain.** Prices above one trillion US dollars per bitcoin are not accepted as
    inputs. Payouts within the accepted prices are never capped. The inclusive maxima are
    `100000000000000` cents per BTC, `1000000000000` whole USDT per BTC (strike or exact
    quote), and `100000000000` premium ticks per contract. Use checked `u128` for amounts.
    Compare before subtracting when payout can be zero, and round up using quotient and
    remainder. Underlying integer prices and strikes must be positive. Only marks and refused
    limits can be zero. An out-of-domain input is a typed quote gap or a durable
    `price_domain` refusal with null `limit_ticks`, so the line never carries that price.
    An out-of-domain calculation fails its ladder step. Positive sub-cent raw quotes can
    be recorded. A computed zero-cent price is invalid. Keep rule 3's minimum strike grid
    step even when the listing index is below it.

    Vector. At the maximum fixing and minimum strike of 100,000 cents, a call owes
    999999999000000 micro-USDT. Refuse both the previous counterexample of 10^38 cents and
    the adjacent 100000000000001. At 8 contracts per account, 32 participants and 32 covered
    shorts, even the conservative 256 paying lots bound gives less than 256 × 10^15 micro-USDT
    payout and 256 × 10^19 for its conversion numerator. Each fee is at most 4,000.
    Adding even this whole hypothetical credit to the format-2 BTC and USDT supply ceilings
    (2,100,000,000,000,000 sats and 1,000,000,000,000,000,000 micro-USDT) fits with room.
    Outside the series, conservation bounds the sum over all exchange accounts by total supply.
    Check the bounds with `cargo +1.96.0 test --locked -p fbx-journal --test format3`.
    [Supply ceilings](001c-record-format-2.md)

38. **Upgrade, funding and admission.** Pin an already opened account outside the reserved
    `ff` range as `settlement_house` in the upgrade. Before listing, fund it by a standard
    `faucet_credit` after upgrade with its ordinary user and custody-house balance rows.
    Inherit the faucet's day checks and enabled assets, including any BTC credit. Require USDT
    among the enabled assets. A failed or ineligible claim leaves listing pending. The faucet's USDT ledger house pays the opening 10,000 USDT.
    The pinned house can trade with its own funds and cover. Use its shared available USDT at
    the event position for all float checks, including after a generation recovery.

    For each new open short count existing covered contracts plus remaining accepted
    opening shorts (including sealed), once each, plus the request. Required available
    float is `30 × current admission index_cents × contracts` micro-USDT. The test reserves
    zero float. Count only opening orders toward gross exposure in addition to positions,
    and count accounts with live orders or positions toward participation. Apply guards
    in order: remembered client answer, price domain, cutoff, valid nonzero lots and
    premium, reference, collar/ceiling, self-trade, BTC cover kind, closing locks, caps,
    available order funds, house float. Use `invalid_order` for zero lots/premium and
    `stale_position` for unavailable close lots. Both sides obey the current premium ceiling.

    Vectors. With A funded and B empty, a 40 USDT claim has cash only if A is pinned.
    One prior short plus a new one with 700 USDT available passes at index 100,000
    (600 required) and fails at 120,000 (720 required). Repeating the refused client ID
    returns that answer after the balance rises.

39. **Listing, cohort and cancel.** S1 uses phase 0 and the nearest eligible daily 08:00 UTC
    expiry at least one hour away. List at the first usable dual sample after funding and
    the prior series' archive. Cite that sample in the listing and use rule 3's grid.
    The initial order cohort is the listing position. Each seal opens the next cohort
    identified by that seal position. New orders can enter it while the sealed outcome is
    pending. Skips leave the cohort and fee state alone. Journal known occupied skips in
    slot order before the next seal or cutoff. Coalesce adjacent skips of the same reason
    within the existing append bound. Treat recorded clock/availability causes and outside
    observations as inputs. Apply spec 1's allocator and rotation (including opening-account
    fallback), commitment encoding and priority, with the option book, rule version 1 and
    the positions of the cohorts. The seal's envelope time is its healthy taken time. It
    must be at or after schedule and strictly before the next slot and cutoff. Freeze the
    mark current at that time, or encode null mark and reference. A missing mark holds
    even an uncrossed batch. Otherwise calculate volume before applying the collar.

    Cancel uses the owned order's sequence and cancels its entire remainder. A sealed
    order records `queued:true`, `change:cancel` and null `queued_at`. Drain by queued
    sequence after the complete outcome including IOC expiry. The final record names that
    sequence and the target, with `cancel`, `already_filled`, `already_expired`, or
    `already_cancelled`. A direct cancel on a known owned terminal order uses the same
    terminal answer. Unknown or foreign targets never emit an option change. Cross-book
    cancel-all keeps the inherited spot record and spot arrays, and adds the option changes
    in accepted order sequence in the same transaction. Each initial option change cites
    the initiating spot `cancel_all` sequence in `cancel_all`. A queued completion cites
    the option queue record alone. This distinguishes a cross-book response from separate
    direct cancels at the same writer time.

    Vectors. Orders 7 and 8 with a skipped slot between admissions still tie at equal
    price in the same cohort. Order 9 placed after seal 10 enters the next cohort and pays
    nothing in seal 10's outcome. A queued two-lot IOC cancel after one lot fills returns
    `already_expired`. After two fill it returns `already_filled`. A partly filled GTC
    cancel removes one lot. A second queued cancel on that remainder returns `already_cancelled`.
    A cancel-all at 12 followed by a queue at 13 on order 7 gives `cancel_all:12`.
    The completion at 16 uses `queued_at:13` and a null `cancel_all`.

40. **Reservations and position identity.** Open positions in ascending filled order
    sequence across both sides. One opening position per filled opening order, identified
    by its own position record sequence and zero-based contract ordinal. Close admission
    locks the earliest unlocked (opening record sequence, ordinal) for the owner's side.
    Fill takes the earliest of that order's own locks and releases short cover per closed
    lot. Cancel or expiry unlocks remaining order-level funds or lots. Ordinals are never
    reused or renumbered. Each position change cites its accepted order. Fill is one
    record per filled order. Follow rules 10–11 for premium, fee, remainder and refunds.
    The first outcome, including hold, uses or releases the arriving fee and makes a GTC
    residual passive. The inherited USDT fee ledger receives fees once.

    Vectors. A two-contract seller with a one-contract fill then cancel releases 100,000 sats
    and leaves 100,000 as position cover. A two-lot buy at two ticks reserves 44,000 micros.
    Its one-lot clear at one tick costs 14,000, releases 10,000 and leaves 20,000 reserved.
    If opening lot 11 has ordinals 0 and 1 and lot 18 has ordinal 0, a two-lot close locks
    11/0 and 11/1. Fill one then cancel: 11/1 precedes 18/0 among the survivors.

41. **Observations and mark.** The two sources appear in Coinbase, OKX order. From the
    first midpoint at or after upgrade, append one sample per UTC minute midpoint in slot
    order. Choose the newest observation received by the slot, by provider time then capture
    order. Apply rule 16 to that observation, including market status and time validity.
    Keep both accepted quotes if their mids diverge. Otherwise use
    `missing`, `invalid`, `out_of_domain` or `stale` for unusable inputs. An unhealthy clock
    has two missing gaps and `clock_healthy:false`. Recover uncommitted lost slots as gaps.
    Quotes use canonical positive exact decimals with at most 12 fractional digits and no
    trailing zeroes. Excess precision is invalid. Use 12-place scaled integers and checked
    operations for midpoint and distance comparisons. Apply age at capture, 10 seconds
    inclusive. A valid sample supplies the mark from commit until the next scheduled
    midpoint, exclusive. An invalid or missing minute makes the current mark unavailable.
    Record the version 1 mark for each valid sample on an open series (including listing).

    Use the sample slot as valuation time. Compute the adjacent minute log returns of
    rule 17, in increasing slot order, over the preceding 24 hours including this sample.
    Use `sqrt((sum_squared/count) × (365 × 24 × 60))`, clamp per rule 17 and round to
    nearest ppm (ties down), or use the 700,000 ppm default. With that ppm converted to
    volatility `v` and ACT/365 time `t`, compute `a=v×sqrt(t)`, `d=ln(S/K)/a`,
    `d1=d+a/2`, `d2=d−a/2`, `N(z)=erfc(−z/sqrt(2))/2`, and
    `(S×N(d1)−K×N(d2))/1000` in ticks from cent prices. Use 128-bit significands,
    nearest-even rounding on each primitive and no fused operations. Use rule 7 for final
    tick and band. The correctly rounded MPFR primitives specify the reference arithmetic.
    S4 adds public greeks and IV. [MPFR reference](https://mpfr.org/mpfr-current/mpfr.html)

    Vectors. 100,000 vs 100,600 diverges and preserves both prices. Receipt at
    07:29:30.000001 misses the 07:29:30 slot. A newer non-trading observation gives an
    invalid gap even when its immediate predecessor was tradable. With 719 returns use
    700,000 ppm.
    At `S=K=10000000` cents, 1,830 seconds remaining and 700,000 ppm, the mark
    is 21 ticks and band [15,27]. Quantizing 21.5 gives 21, while 21.5001 gives 22.
    A buy limit or a clearing candidate of 28 fails that band.

42. **Fixing.** Evaluate at E, then each whole minute through E+6h inclusive.
    Use due immutable midpoints or explicit gaps, even after recovery. Step 1 takes the
    floor of the mean of valid dual indices. Step 2 keeps a valid dual value regardless of
    anchor age. For other slots take the usable primary or the divergent mid nearer the
    latest valid dual anchor at or before the slot. Exact distance ties go to Coinbase.
    Use inclusive 2% and one-hour guards on the exact mid, round accepted mids down to cents,
    discard zeroes, and floor the mean of the surviving slot cents. Both window steps check
    count before longest gap. Skip steps 3 and 5. Step 4 uses the latest dual anchor at E
    if up to two hours old. The listing sample supplies the terminal anchor if there is
    no later dual index. If at E the anchor is strictly older than 24 hours, step 7
    can resolve at E after steps 1, 2 and 4 fail. At later minutes, test step 6 first
    on the 30 preceding midpoints, as step 1. If it fails, take step 7 when that evaluation's
    latest dual anchor is over 24 hours old or at the deadline. Use the latest anchor
    at that evaluation. No later window is eligible.

    Store the decisive minute as `evaluated_at`. Evidence is the sorted sequence list of
    the listing, the latest existing pre-window dual sample, and all midpoint records
    from the first window through the decisive minute, exclusive of the minute itself.
    Bit 0 of `valid_slots` denotes the oldest slot of the winning window, and anchor
    steps set the mask to zero. Give one earlier failure per smaller step number,
    using `coverage` before `gap`, `anchor` for step 4, `disabled` for 3 and 5,
    and `deadline` when step 6 did not pass before step 7 resolved.

    Vectors. Thirty slots at 140,000 give step 1 and mask 1073741823. 27 dual slots
    with three consecutive gaps fail step 1 with `gap`. Three usable single-source
    replacements give step 2. At anchor 100,000, 99,700 and 100,300 choose the Coinbase
    mid. An out-of-domain source and a missing other source yield one slot gap. An
    all-gap window with 79,900 from 40 minutes ago gives step 4. A passing deadline
    window at 140,000 gives step 6. On a failed deadline window with anchor 100,000,
    step 7 pays at 100,000. At E with the anchor 24 hours and one minute old and no
    usable window, step 7 resolves immediately.

43. **Cutoff and atomic groups.** Admission stops at cutoff by writer time. Finish a
    timely seal and drain its cancels before the cutoff sweep. The cutoff transaction
    expires every remaining order in accepted order sequence, releases its holds and
    freezes positions. Settlement requires that completed freeze and committed fixing.
    Set `last_seq` on cutoff, outcome and settlement to the inclusive final record of
    that atomic group, even when it equals the header's sequence. Finish older durable
    work and due spot work under rule 6, then settle before taking a later request. The
    whole group has one generation, series and writer time. Append requires the endpoint in the same
    call. Replay computes its members and end independently. Keep order and original
    reserve in the same transaction, and persist releases with their causes.

    Write an outcome's fills with their position changes in order sequence, rotations
    in account order, IOC expiries in order sequence, then changed reserves in order
    sequence and balances in account and BTC/USDT order. The cutoff uses the same
    expiry and release order. The settlement writes exercises/assignments in opening
    record order, conversions in pair order and changed balances. A balance row records
    shared available and this series' order and position reserve subtotals once per
    changed account and asset, including the fee ledger as applicable. The independent
    replay treats these as derived checks.

    Vectors. A timely 07:29:50 seal for two lots fills one after cutoff, releases only the
    unfilled order part and retains filled cover. Header 20 with `last_seq:24` is incomplete
    at 23 in both append and archive confirmation. If `S=K=10000000`, a lot closes, releases
    100,000 sats and pays zero in both assets.

44. **Scarce cash.** Sort surviving individual contracts separately on each side by
    opening record sequence and ordinal, then pair equal ranks. Start with the pinned
    house's available USDT and decrement it in that order. Apply rule 13 once per pair,
    even when the house is also a trader. Net transfers to a shared account for ledger
    posting only. A cash credit to the house as a holder does not replenish this
    settlement's cash allocation. The conversion names both opening positions and their
    zero-based ordinals and the three actual transfer legs. Its envelope names the
    short owner. Derive unspent cover by subtraction. The exercise amount is the
    cash-equivalent obligation. Zero payoff closes and returns all cover without conversion.

    Vectors. Strike 100,000, fixing 10,100,000 and survivors 11/1 then 18/0 each owed
    10,000 USDT with exactly that much float: 11/1 gets 10,000 USDT, 18/0 gets 99,010 sats,
    the house gets 99,010 sats and each short gets 990 sats released. Swap the longs
    and replay fails. With strike 100,000, fixing 20,000,000,000 and float 9,850 USDT,
    give the long 9,850 USDT and 99,951 sats, the house 49 sats and the short zero
    release. At 140,000 a full cash 40 USDT claim gives 28,572 sats to the house and
    releases 71,428. Settlement has zero fee.

45. **Restart and public cut.** Encoding 6 retains the inherited state plus the pinned house,
    phases, series, required sample history, marks and fixing evidence, cohorts, rotation,
    remembered client and cancel answers, orders, sealed inputs, queues, all owned holds
    and surviving ordinals, and the settlement and publication cuts. Use the existing
    envelope and chain anchor, canonical sorted JSON and decimal amounts for option
    state. Order enumerated state by typed series ID, account ID, record position and
    ordinal as appropriate. A snapshot covers a committed boundary. Restore validates
    the digest and ancestry, cross-checks ownership and conservation, and replays the
    tail. Validate snapshot plus tail against full replay. Confirm through `last_seq`
    before publishing, and archive a series only after settlement confirmation.
    Replaying a fixing or settlement advances the stage once. Recovery retains the
    chosen active ancestry and the house identity on that ancestry.

    Vectors. Restart between seal 10 and outcome 12 with the same frozen mark. Commit a
    fixing at 14:02 after restart with `evaluated_at:14:00`. Restore after settlement
    20–24 with confirmation through 23 and report pending publication with zero private
    positions. After confirmation through 24 publish once, with archival citing 20.

46. **One start record.** A format-3 generation starts with exactly one record: the
    `format_upgrade` of rule 38, whose body is `from_format` 2, the parent's generation,
    hash and sequence number, and `settlement_house`, and nothing else. It is the only record
    of its kind in format 3. No other record starts a format-3 generation, so one chain can
    switch to format 3 once, and every feature that takes effect in format 3 (rule version 3,
    options, more spot books) rides on that one switch. The first draft of plan 1zzn named a
    second start record, `format_upgrade` with `purpose` `spot_markets`; it was never written
    anywhere, and it is retired: a `format_upgrade` of record format 3 with any field beyond
    those five is refused. Other spot books are listed inside the generation (plan 1zzn,
    rule L2).

    Vector. `tests/record_lines_format3_shape.json`: the upgrade at line 3 has hash
    `2e2998d60c93abc7d979d9d519c6f6122ddec3578f20b0a8c43e8722cc10d4d0`; the same record with
    `"purpose":"spot_markets"` added is refused by `fbx-journal` and by `check/journal_lines.py`.

47. **An empty format-3 generation is valid.** Right after the switch a generation holds no
    option series and no spot book beyond BTC/USDT. It is valid, replays to the state the
    parent left plus the pinned house, takes snapshots, and seals batches at rule version 3.
    Nothing in it requires an `option_*` record or a listing. Chain 1 of the vector file is
    the upgrade followed by one BTC/USDT `seal` naming rule version 3. A `seal` naming rule
    version 3 is accepted only in a format-3 generation (record format 2, section 9); the
    same seal in the format-2 generation of that file is refused, and so is a format-3
    BTC/USDT seal naming 2.

48. **Encoding 6 is the one snapshot of a format-3 generation.** It is canonical JSON (keys
    sorted, no spaces) of an object with these members:
    - `format`: 6.
    - `spot` and `spot_format`: the BTC/USDT spot projection as lowercase hex of encoding-4
      bytes (`spot_format` 4) or encoding-5 bytes (`spot_format` 5), as before. BTC/USDT is
      always present.
    - `options`: the option state. Present exactly when it differs from the opening state:
      the state `format_upgrade` leaves (the pinned house and the upgrade's time, the
      confirmation frontier, nothing funded, sampled, listed, answered or archived). A
      generation that never listed a series, and never funded the house, writes no `options`
      member, and a restore rebuilds the opening state from the upgrade record and the
      confirmation frontier. A writer that writes an `options` member equal to the opening
      state, or a restore that reads one, refuses: there is one byte form for one state.
    - `books`: an object from typed book id to the lowercase hex of that book's state bytes
      (plan 1zzn, rule L4), for every listed spot book other than BTC/USDT. Absent when none
      is listed.
    A format-2 snapshot (encodings 3 to 5) is untouched. Restoring encoding 6 and encoding it
    again gives the same bytes. Encodings 3 to 5 refuse a state that holds an ETH book or ETH
    reserve. Vectors: `check/snapshot_encoding_6.json` pins the bytes and SHA-256 of three
    states: BTC/USDT only with no option state, the same with ETH listed and empty, and
    ETH listed with paper funds. A test also checks that option state which differs from the
    opening state is written as the `options` member and read back to the same bytes.

49. **A generation with no series writes no option records at start.** At each start the
    writer completes a pending option seal, drains option cancels and writes `missing`
    samples for every elapsed sample slot (rule 5). In a format-3 generation that never
    listed a series or recorded a sample (funding the house changes nothing here), none of this applies and the
    start appends zero option records, whatever time has passed. Once a sample, a series or
    an answer exists, the start recovers as before. Vector: a format-3 generation with no
    series, restarted ten minutes after its upgrade, has the same head before and after.

50. **The line oracle reads format 3.** `check/journal_lines.py` checks the lines of
    `tests/record_lines_format3.json` and `tests/record_lines_format3_shape.json` without
    the Rust crates: each line's canonical form, hash, field set and chain; the one start
    record (rule 46); the seal rule versions (rule 47); the listing and its order (plan 1zzn,
    rules L2 and L3); and each option kind's field set, its decimal strings and the domain
    bounds of rule 37. It does not replay option economics: the refused vectors that need
    state (a premature seal, a fixing's ladder, a conversion's ordinals and the like) are
    listed by name in the oracle, which fails if it ever refuses one of them, so the list
    cannot go stale. Accept and refuse vectors: both files.

### S1 record inventory

Each record has the format-3 envelope's generation, sequence, previous hash, writer time
and account scope. The table includes the option kinds and their inherited entry points.

| Kind | Facts | Replay decisions |
| --- | --- | --- |
| `format_upgrade` | Format-2 parent and settlement house; the only start record of a format-3 generation (rule 46) | Active terms, pinned house, initial checkpoint |
| `book_listed` | A spot book other than BTC/USDT, by typed id, with its terms (plan 1zzn, rule L2) | Lists the book once, before any record naming it |
| `account_opened`, `faucet_credit`, `balance` | Trading account, faucet day and assets, user and faucet-house balances | Initial rotation, conserved opening float, shared funds |
| `option_sample` | Slot, clock flag, ordered quotes or typed gaps | Index, marks, every fixing branch |
| `option_listed` | Series, cutoff, expiry, phase, index, sample | Immutable contract, cohort, fallback |
| `option_mark` | Series, sample, model version, index, volatility, mark and band | Admission and seal reference |
| `option_order`, `option_order_rejected` | Client ID, effect, cover, quantity, limit, lifetime, mark and refusal | First answer, admission, priority and holds |
| `cancel_all`, `option_order_change` | Spot results; option target, initiating cancel-all or queue link, expiry or terminal result | Cross-book cancel, drain, exact release |
| `option_reserve` | Order, locked lot counts and held BTC/USDT | Owned order reserves |
| `clock_sample`, `seal_skipped`, `option_skip_range` | Clock estimates, missed slot ranges and reasons | Seal eligibility and retained priority |
| `option_seal` | Schedule, frozen mark and reference, model version, commitment | Cohort, rotation, price and cutoff |
| `option_outcome` | Seal, price, volume, hold and atomic end | Verify auction and complete confirmation |
| `option_fill`, `option_rotation` | Seal, order, lots, price and fee; account rotation | Transfers, fee and future priority |
| `option_position` | Originating order, opening lot, side, quantity and action | FIFO locks and settlement IDs |
| `option_balance` | Asset, shared available and series reserve subtotals | Exact accounting and conservation |
| `option_cutoff` | Cutoff and atomic end | Order expiry and position freeze |
| `option_fixing` | Expiry, decisive minute, evidence, mask, failures and price | First eligible fix |
| `option_settlement` | Fixing, per-contract payout, lots and atomic end | Exactly-once settlement and publication |
| `option_exercise` | Opening lot, owner, side, quantity and obligation | Exercise, assignment or worthless close |
| `option_conversion` | Paired opening lots and ordinals, three transfer legs | Cash priority, holder credit and cover release |
| `segment_confirmed`, `option_archived` | Confirmed frontier; series and settlement ID | Public cut and listing eligibility |
| `snapshot`, `region_loss_recovery` | Covered position, encoding and digest; selected ancestor and lost-segment evidence | Restore, retain terms and replay the tail |
| Inherited spot and custody kinds | Original format-2 bodies | Shared balances, fees and durable spot work |

The S1 journey is decidable from the active chain given its recorded clock and outside
inputs. The chain cannot prove the authenticity or completeness of outside captures.
Part (b) still implements and verifies economic replay, encoding-6 bytes, numerical
conformance and the writer capacity gate. Format validation here uses PostgreSQL's JSON
operators and the existing decimal wire representation. [PostgreSQL JSON reference](https://www.postgresql.org/docs/17/functions-json.html)

### S1 writer and replay plan

Use the V27 append function after the format-2 parent without changing the deployment
floor or startup selection. Encoding 6 keeps an encoding-4 or encoding-5 spot projection,
canonical JSON option state when it differs from the opening state, and the state of every
listed spot book (rule 48). Restore the spot projection, then transfer each option hold
from projected available funds to its owner in the shared ledger. Independently replay expiry
from the chain and compare the exact settlement group before moving the public cut.

Run the two section 8 integration targets and the four-crate format suite on server 2 with
disposable storage. Compare full replay and snapshot-plus-tail over the same journal, then
re-run the journey with each section 8 wrong build. Use MPFR's rounding rules as the reference
and the pinned puremp float primitives for the writer implementation.
[MPFR reference](https://mpfr.org/mpfr-current/mpfr.html)

## 12. The format switch

Class A (it changes what the live writer writes once the setting is on). This section builds only
the code, behind a setting that is off. It raises no reader floor and grants no append function:
those belong to the readers-first release.

51. **The setting.** `format3_switch`, true or false, absent means false. It lives beside the
    exchange's other per-exchange settings: an optional key of `deploy/aws/pilot-settings.json`,
    handed by the rollout to the play as `format3_switch`, written to the host's settings as
    `FBX_FORMAT3_SWITCH=true` (nothing when false) and read by the exchange at start like
    `FBX_PRUNED_SNAPSHOTS`. Any other value refuses the start. Turning it on is a blocking
    release stop named `format-switch`; this section does not turn it on.
52. **When it acts.** Only a start that finds a record format 2 head with the setting on.
    Set on a format 3 head it does nothing. Set off, a format 3 head starts as it is: the
    setting is not a way back. Off or absent, a format 2 start writes exactly what it writes today.
53. **Order.** The start restores, replays, confirms segments and completes any sealed batch
    (every start already does). Only then does the switch run, so a pending seal is drained first
    and no batch sealed under rule version 2 is settled in the new generation.
54. **Preflight.** Before any write, five checks, in this order: `head-format` (a format 2
    generation), `terms` (no rail and the USDT faucet enabled: a faucet-only test exchange),
    `pending-seal` (no batch sealed without its outcome), `reader-floor` (the database's
    `schema_floor` exists, the writer can read it and holds a release above 27) and
    `append-grant` (the writer may execute `fbx_append_format_3_s1`). The first failure prints
    one line, `format switch refused: <check>: <reason>; starting on record format 2`, and the
    start goes on in format 2. No record is written and the start does not exit, so the next
    start tries again. The writer's role must be able to read `schema_floor`; the readers-first
    release grants it, and until then the check refuses by name.
55. **Records.** In this order: an ordinary `account_opened` for the settlement house, the
    keyless trading account `AccountId` of the 16 bytes `fbx-settle-house` (skipped when the
    account is open); the `format_upgrade` (`OptionsUpgrade`) alone in its own transaction,
    in a new random generation, pinning that account; then a snapshot, encoding 6, before the
    start serves. The account is funded later by the faucet, not by this step.
56. **Crash safety.** The upgrade is one atomic append. A process that dies after it and before the
    snapshot restarts from the format 2 snapshot, replays the upgrade and comes up on the
    format 3 generation; nothing is written twice.
57. **What a trader sees.** Every batch sealed after the switch names rule version 3 and is priced by
    second price (spec 1zzm). Open orders carry over with their priority. Balances do not change.
    The generation id changes: a signed request with the old id gets the documented 401
    `generation` once and re-reads `GET /v1/markets`.
58. **One way.** The old binary stops at the reader floor; nothing deletes a record. Fix forward.
59. **What it does not do.** It lists no option series, lists no extra market and enables no route.
    The option state stays dormant and a start writes no option record (rule 49).
60. **Operators.** `pilot-ops.sh health` prints the head generation's record format and the rule
    version of the last seal, read-only.

Format-3 amendments: none. Every fact the switch needs is on the chain: the house id is in the
upgrade record and its account opening is an ordinary record before it.

## 13. The format-2 step

Class A (it changes what the live writer writes once the setting is on). This section builds
only the code, behind a setting that is off. It raises no reader floor and grants no append
function. The owner approved it on 2027-01-01: format 2 first, as its own release, then format 3
(section 12) a day later.

61. **Why the pilot is on format 1.** Section 12's switch needs a format-2 head, and the pilot's
    head is format 1: last seal rule version 1, `rails` `[]`, faucet on, certification. Its journal
    was launched without custody terms. `Writer::begin` moves a format-1 journal to format 2 only
    when it is given custody terms, and the exchange gives them only through `FBX_LAUNCH_TERMS`.
    `launch_terms::judge` refuses that setting on a journal launched at format 1 ("the setting
    never upgrades it"), so the upgrade branch is never reached. No spec says this was meant. This
    section adds a separate path. `judge` and `FBX_LAUNCH_TERMS` do not change.
62. **The setting.** `format2_step`: the SHA-256, 64 lower-case hex, of the one step file the
    start may apply; absent means off, and any other value refuses the start. It takes section
    12's route: an optional key of `deploy/aws/pilot-settings.json`, handed by the rollout to the
    play as `format2_step`, written to the host's settings as `FBX_FORMAT2_STEP=<hash>` (nothing
    when absent), read by the exchange at start. So the pull request that turns the step on names
    one exact file: its terms, operator keys, seeds and signatures. The owner's approval of that
    pull request is the approval of those keys and amounts, and the `format-switch` evidence
    holds the value. Adding, changing or removing it is the blocking release stop
    `format-switch`, the same stop as section 12's setting, and so is a changed line that gives
    it its value or default in the play, compose or server source. This section does not set it.
63. **The step file.** The step needs two things the pilot does not hold: format-2 terms and the
    money for the faucet's houses. Both come in one owner-only file, `format2-step.json`, in the
    exchange's data directory (`FBX_DATA_DIR`, `/var/lib/fbx` in the stack). The file is read as
    `FBX_LAUNCH_TERMS` is: no link followed, a regular file owned by the process's user, no group
    or other access, at most 64 KiB. It is one JSON object with exactly two keys:
    - `terms`: launch terms in `FBX_LAUNCH_TERMS`'s grammar (spec 1z), with `rails` `[]`, the two
      operator public keys, `faucet_assets` `["BTC","USDT"]`, and explicit `limits` and `markets`;
    - `funding`: `house_adjusted` bodies exactly as the journal holds them (record format 2,
      section 4), each with `reason` `seed` and both operators' signatures.
    The file holds public keys and signatures only, never a private key.
64. **Order.** The start restores, replays and completes any sealed batch, as every start already
    does. Only then does the step run, so a pending seal is drained first. Then comes section 12's
    switch, when it is asked for.
65. **Preflight.** Before any write, in this order. The first failure prints one line,
    `format-2 step refused: <check>: <reason>; starting on record format 1`, and the start goes on
    in format 1. No record is written and the start does not exit, so the next start tries again.
    - `head-format`: the head generation is format 1. A format-2 or format-3 head skips the
      preflight (rule 69).
    - `mode`: the exchange is not production (its faucet is on).
    - `step-file`: the file is present and passes the reads of rule 63.
    - `step-hash`: the file's bytes hash to the setting's value (rule 62), so a file placed on the
      host can only be the one the gated setting names; then it must parse.
    - `terms`: no rail (so no real-money rail and no test rail), the faucet listing BTC and USDT,
      not pilot rules and not Money v0. The terms hold the operator keys the records need.
    - `funding`: each record passes exactly the checks the operator route
      `POST /operator/v1/house_adjust` makes. The writer builds the ledgers the upgrade would
      open and applies each record to that copy, in memory, with the same code
      (`Ledgers::adjust`). So both signatures must verify against the terms' two operator keys,
      no nonce may repeat, a seed must be positive, and the amount must be within the ceiling.
      The houses must then cover at least one faucet claim.
    - `new-journal`: the start did not itself launch the journal. A start on an empty journal
      launches format 1 in the generation it was given, and the upgrade needs a new one, so the
      step waits for the next start.
    This path needs no new trust. Nothing else in the repository names the pilot's operator keys
    (the pilot has no launch terms and no operator listener), so the file's terms are their only
    source; `step-hash` binds that file to the gated setting, and the signatures are checked
    against its keys by the code that checks them on the route.
66. **Records.** In this order:
    - the `format_upgrade` alone in its own transaction, as `Chain::upgrade_with` writes it: a new
      random generation, `from_format` 1, `rule_version` 2, the terms, and `opening`, the users'
      balances B and fee account F at the parent;
    - each funding `house_adjusted` with its house's `balance`, one transaction each, as
      `Writer::adjust_house` writes them;
    - a snapshot (encoding 4) before the start serves. Without it a restart would replay the
      whole format-1 tail (about 11.2 million rows) on 2 CPUs.
    The line is `format-2 step: record format 2 started, <n> house funding records applied,
    snapshot written`.
67. **What the upgrade carries on a rail-free, faucet-only exchange.** `assets` (the four of
    format 2), `rails` `[]`, the two operator keys, `limits` (certification's asset limits, which
    no rail uses), `markets` (below), `faucet_assets` `["BTC","USDT"]`, `rule_version` 2 and
    `opening`. The houses that must exist are the BTC house `ff010000000000000000000000425443`
    and the USDT house `ff010000000000000000000055534454`. They are ledger accounts and open with
    the upgrade at 0; the funding records fill them. ETH and TRX houses stay at 0.
    `markets` is chosen so that traders see no change except at extremes: `max_lots` 10,000,000
    (1,000 BTC, rule version 1's constant), `max_open` 200 (version 1's), `min_price` 1,
    `max_price` 10,000,000,000 ticks (100,000,000 USDT a BTC) and `max_value` 10^14 micro-USDT
    (100,000,000 USDT). Both are the hard maxima. Version 1 has no price range and no value
    limit, so an order above 100,000,000 USDT a BTC, or worth more than 100,000,000 USDT, is
    refused `price_range` or `value_too_large` after the step. Decision 4's certification values
    (1 BTC, 1,000,000 USDT) can follow later by a signed `limits_changed`.
68. **Prices do not change.** Rule version 2 is rule version 1 with its order limits read from
    the journal (record format 2, section 9; spec 1, "Units and limits"). Rule 9's step 2 says so
    itself: "This text is step 2 of rule versions 1 and 2." Clearing, priority, the collar and
    the 0.004 USDT fee are version 1's. The batch open at the upgrade stays version 1, and its
    seal, the first after the upgrade, carries 1 (record format 2, section 9). Every later seal
    carries 2 and prices a batch exactly as version 1 would.
69. **Idempotent and crash safe.** The upgrade is one atomic append. A format-3 head does nothing.
    On a format-2 head the step writes no upgrade. It applies each funding record whose nonce the
    journal has not used, in the same checks and records as rule 66, and skips each used one.
    It writes no snapshot. That start's file must carry the journal's own terms, or it is
    refused (`terms`: "the file's terms are not the journal's"), and the line ends
    `starting on record format 2`. So a process that dies after the upgrade and before the
    snapshot restarts on format 2 by replay, and a process that dies before a funding record
    gets it at the next start. This is also how the owner tops the houses up later: sign new
    records, replace the file, restart.
70. **What a trader sees.** One generation-id change. A signed request with the old id gets the
    documented 401 `generation` once and re-reads `GET /v1/markets`. Balances, open orders and
    their priority carry over, and nothing else changes except rule 67's extremes. The faucet
    pays from the houses from now on. Funded in the same start, it pays from the first request.
71. **The faucet when the houses cannot cover a claim.** A claim answers 409 `faucet_empty`,
    writing nothing. The message says the faucet's test-money float is used up until the
    operators fund it, that nothing was credited, and to try again later. `POST /v1/guest` (the
    page's guest and the API guest) answers the same 409 `faucet_empty` before it creates any
    account or key, so no unfunded guest exists. `/v1/markets` already shows `faucet` false then.
    A terms list with no asset keeps `faucet_closed`. The page and `llms.txt` say this.
72. **The float.** Section 12's switch pays the settlement house from the faucet, and traders pay
    from it, so the float is sized by the exchange's daily ceilings. At most 500 claims a day
    pass the faucet quota (`FAUCET_CLAIMS_PER_DAY`, page guests and signed-up accounts), and at
    most 200 API guests a day claim once each (`API_GUESTS_PER_DAY`, outside that quota): 700
    claims a day. Thirty days are 21,000 claims. A claim pays 0.1 BTC (10,000,000 satoshis) and
    10,000 USDT (10,000,000,000 micro-USDT). So the BTC seed is 21,000 x 10,000,000 =
    210,000,000,000 satoshis (2,100 BTC) and the USDT seed is 21,000 x 10,000,000,000 =
    210,000,000,000,000 micro-USDT (210,000,000 USDT). Both are far below the ceilings (2.1 x
    10^15 and 10^18) and below 2^64 - 1. It is test money: nothing leaves the exchange.
73. **Signing, offline.** `check/format2_step.py` never reads or makes a private key. `prepare`
    prints and writes the terms, the two unsigned bodies (fresh random nonces) and the exact
    bytes each operator signs: `fbx-house-adjusted-v1` followed by the canonical JSON of the body
    without `operators`. `sign` asks the operator's own ssh-agent (`SSH_AUTH_SOCK`, the key
    loaded with `ssh-add -c`) for the Ed25519 signature of those bytes, as `fbx-operator` does,
    and checks it against the key's `.pub` line. `fbx-operator` itself signs only mainnet kinds,
    whose bytes also carry the launch hash and generation, so it cannot sign these. `assemble`
    matches the four signatures to their keys and writes the file. `verify` checks a file against
    the two public keys: the grammar, rules 65 and 67, and every signature (RFC 8032). The
    runbook gives the owner's steps. `assemble` prints the `format2_step` value that names the
    file. `pilot-ops.sh format2-file <file>` verifies the file on the build machine, then puts
    it in the exchange's data directory, owner-only; with the hash bound, a wrong file there only
    makes the step refuse.
74. **One way, and rollback.** The step is one way for the journal: nothing deletes the upgrade
    and no later record returns to format 1. It raises no reader floor, so it is not one way for
    the binary. Every release since record format 2 (spec 001c) reads format-2 chains and
    encodings 4 and 5, the release now live included. After the step, a rollback to the previous
    release starts it on the format-2 head: it ignores `FBX_FORMAT2_STEP` and the file and serves
    format 2. The last release that can be rolled back to changes only with section 12's
    readers-first release (the floor above 27).
75. **Operators.** `pilot-ops.sh health` already prints the head generation's record format and
    the last seal's rule version (rule 60).

Format-2 amendments: none. Every record the step writes is record format 2's, as specified.
