# Spec 1: the batch exchange core, built for production, opened in certification

Status: approved by Rahul 2026-11-04.
Date: 2026-11-03.

## What this is

The core of a BTC/USDT frequent batch exchange, written as production code: matching, accounts,
the API, records and the web page. It opens in a **certification environment** with test assets
that have no value. Real money needs more than this spec. It needs identity checks, custody,
surveillance, resilience and a licence (specs 2 to 5 in `prod-requirements.md`), plus counsel's
sign-off. What spec 1 builds is meant to be kept: those specs add to it through named interfaces (deposits,
identity, surveillance feed), and none of them replaces it.

The claim we test, stated with its limits: inside one batch, arriving first earns no better
price, because every fill in the batch is at one price. Arriving in an earlier batch does earn
priority (rule 8). Speed still matters for getting in before the seal and for reacting to
outside prices; the page says so.

## Who uses it

- **Retail trader:** signs up on the web page with email, password and a second factor (TOTP),
  places and cancels orders, and sees each batch's price, the curves that set it, and their
  fills.
- **Market maker:** creates a signed API key on the same page and runs a sample bot of under
  50 lines of Python, from a clean virtualenv, with one `pip install fbx-ccxt`.
- **Test assets:** each account can claim 10,000 test USDT and 0.1 test BTC a day from a faucet.
  A faucet credit is its own event type, separate from the deposit event that spec 3 adds.

## Units and limits

- Prices are integers in cents of USDT per BTC (tick 0.01 USDT). Sizes are integers in lots of
  0.0001 BTC. USDT balances are integers in micro-USDT, so price × size is exact. Money math
  uses checked 128-bit integers and no floating point.
- Per account: at most 200 open orders and 20 requests a second; over a limit, the API answers
  429 with a published error code.
- Rule version 3 (approved 2026-12-31) is rule version 2 with rule 9's second-price step 2; it
  applies to every batch sealed in a record-format-3 generation and to no other.
- Rule version 2 (record format 2, section 9, approved 2026-11-12) reads the order limits from
  the journal: size, price range, order value and open orders per account, signed by both
  operators and changed from the next batch to open. Certification's are 1 BTC, 0.01 to
  100,000,000 USDT, 1,000,000 USDT and 200 orders. Rule version 1's constants stand for
  format 1.

## Market rules

1. **One market.** BTC/USDT. Seals follow a fixed schedule aligned to UTC: one every **seal
   interval**, a config value from 500 ms to 1 hour that divides an hour evenly.
   Certification starts at 1 minute. A seal waits only for the previous batch's outcome
   record and queued requests (rule 4, "Next seal"), and none happens during a records outage
   or a clock fault (Records 3 and 7). Several intervals on one book (for example every
   500 ms and every hour) is a later spec; spec 1 keeps the parts it would need ("Designed for
   later", below).
2. **Orders.** Limit orders, buy or sell, each with a client order id. A repeat of the same
   client order id returns the first answer and places nothing new. Time in force is
   good-till-cancelled (rests until filled or cancelled) or immediate-or-cancel (takes part in
   one clear; any unfilled part is then cancelled).
3. **Reference price and checks.** The reference price is the last clearing price if it is under
   10 minutes old. Otherwise it is the mid of the best bid and ask in Coinbase's BTC-USDT
   level-1 order book (`/products/BTC-USDT/book?level=1`), rounded down to the tick. It is
   fetched over verified TLS and used only if the book's own timestamp is under 10 seconds old
   and no more than 1 second ahead of our clock. A book in an auction, missing a side, crossed
   (bid above ask), at a zero price or with a mid under one tick gives no quote. (The ticker is not used: its time is the last trade's, often minutes old on this
   market.) If
   neither is available, there is no reference: new orders are rejected with "no reference
   price", and a seal ends in a hold (rule 4). A second, independent feed is spec 4.
    - On acceptance, an order is rejected if it is above 1,000 BTC, if a buy is priced more than
      10% above the reference, or if a sell is priced more than 10% below it (MiCA
      Art. 76(7)(d)).
    - A background task fetches the Coinbase price every second. At acceptance and at each
      seal, the reference is the last clearing price if it is under 10 minutes old, otherwise
      the latest fetched Coinbase value that passes the checks above at that moment. At the
      seal it is frozen and journaled with the seal, or marked absent. The seal never waits on
      a network call.
    - **Collar:** if the clearing price would be more than 10% from the frozen reference, the
      batch ends in a hold, and the page shows "price collar: batch held".
4. **Seal and batch outcomes.** One writer thread takes every order, modify, cancel and seal in
   a single sequence, and that sequence decides everything below. An order belongs to the
   batch that is open when the writer accepts it. A cancel or modify takes effect at once or
   is queued, by the target order's state (below), whichever batch is open. Each reply names
   the target order's batch and says whether the request took effect or was queued; a queued
   request later gets its own final reply.
    - **Outcomes.** Every sealed batch ends in exactly one outcome record, of one of three
      kinds:
        - a **clear**, with a price, a volume above zero and fills (rule 10);
        - a **no-trade**, when no buy and sell cross (rule 9, step 1);
        - a **hold**, with a reason: collar or no reference (rule 3).

      After a no-trade or a hold, good-till-cancelled orders stay in the book unchanged,
      keeping their batch for priority, and take part in the next seal; only an unfilled
      buy's fee reserve is released, since the order is passive from then on (rule 7). Immediate-or-cancel
      orders expire after any outcome.
    - **While N awaits its outcome** (normally a few milliseconds; longer only during a records
      outage or a recovery), batch N+1
      is open and takes new orders with the usual checks and reserves. Orders sealed into N
      count as open for funds and for the self-trade check.
    - **Changes are immediate unless the order is sealed.** An order is **sealed** from the
      seal of a batch until that batch's outcome record. At every other time (except a
      records outage, Records 3), a cancel or modify is applied when the writer takes it and answered "cancelled" or "modified"; a
      cancelled order takes no part in the next seal. The writer's order is what counts, not
      the time a request was sent.
        - Rahul's example, with a 1-minute interval: the batch seals at 12:01:00. A retail buy is placed at 12:00:01,
          news breaks at 12:00:10, and the writer takes a cancel at 12:00:15. The buy is
          removed at once and does not trade at 12:01:00.
        - Contrast: a resting order is sealed into the 12:01:00 batch. A cancel the writer
          takes in the milliseconds between that seal and the batch's outcome record is
          queued; it applies right after the outcome, unless the outcome filled the order.
    - **Why sealed orders wait.** The seal is the auction's cut-off, like the end of a Xetra
      call phase, after which the price is set from the orders in the book.
        - **The price.** If the batch clears, its price follows from the sealed orders and the
          frozen reference alone; rule 9 never needs the tie-break (see its step 2). No indicative
          price for the open batch is public before the seal (rule 13), and an order, cancel or reference
          change in the last second can move the result by any amount. A cancel after the seal would let a trader who now expects a bad fill
          walk away while others stay committed, and each such cancel can move the price for
          everyone left. A firm seal means every order that was in at the cut-off trades on
          the same terms.
        - **The record.** The seal record holds `C`, a hash of every sealed order (rule 11),
          so the set of orders in a batch is fixed and recorded at the seal.
        - **No cancel-only window.** A window after the seal in which only cancels are allowed
          would delay every outcome by its length. Rahul asked for the fastest possible seal
          (2026-11-04), so spec 1 has none.
        - **How long.** Nothing in the clear waits for an outside input, so the time is the
          writer's own work: target p99 under 100 ms from the scheduled seal time to the
          committed outcome record, measured as Done when item 9 defines. Orders stay sealed
          until that record is committed, however long it takes.
    - **Changes to sealed orders.** A cancel or modify of a sealed order is answered "queued".
      Queued requests are applied in writer order right after N's outcome record, before N+1
      can seal. Each is checked again then (funds, self-trade, size), and a failure gets its
      own reject event and reply.
        - A modify names the order's new remaining size and the remaining size it expects. If
          N's outcome changed the remaining size (a partial fill), the modify is rejected with
          "order changed by fill" and the order stays as the outcome left it.
        - A modify is all or nothing: if its new order fails a check, the original order stays
          exactly as it was.
        - Several queued requests on one order apply in writer order; each sees the result of
          the one before. A request against an order that is already gone is answered "already
          filled", "already expired" or "already cancelled".
        - Cancel-all cancels the account's unsealed orders at once and queues cancels for its
          sealed ones. The reply lists both sets, and each queued cancel gets its own final
          reply.
        - The order view and the API show each order's batch, whether it is sealed, any queued
          request, and the funds it holds.
    - **Next seal.** Batch N+1 cannot seal until N's outcome record is committed in the
      database and N's queued requests are applied. It does not wait for the bucket copy;
      replies and public outcome data do (Records 3, rule 13). No seal happens during a
      records outage or a clock fault (Records 3 and 7). If N+1 cannot seal at its scheduled time, it seals at the first
      scheduled time after that; each scheduled time skipped is journaled as a "seal skipped"
      record and counts as a miss in Done when item 9. The page and the API show the next
      seal time, or "after batch N's outcome" while N is unresolved. Reserves stay held
      throughout.
5. **Modify and cancel.** Both apply at once unless the order is sealed; a sealed order's
   requests queue until the outcome (rule 4). Lowering an order's size keeps its priority.
   Changing its price or raising its size is a cancel plus a new order in the current batch, so
   priority is lost (as on Xetra, T7 Market Model §5). **Cancel-all** removes all of an
   account's unsealed orders in one call and queues cancels for its sealed ones (the maker's
   kill switch). It does not block new orders.
6. **Funds and self-trade.** On acceptance, a buy reserves `price × size` plus the trading fee
   (rule 7) and a sell reserves its size; an order the balance cannot cover is rejected. A fill releases the reserve for the
   filled part, and a buy filled below its limit gets back the difference. An account cannot
   have a buy and a sell that cross; the later one is rejected.
7. **Passive and aggressive.** An order that was resting when this batch opened is **passive**.
   An order accepted during this batch is **aggressive**. The unfilled part of an aggressive
   good-till-cancelled order rests and is passive from the next batch on, keeping its batch.
    - **Trading fee** (Rahul, 2026-11-05). An aggressive order that fills in its batch pays the
      fee of that batch's rule version once, however many lots it fills and however many
      orders it fills against; rule version 1 sets it at **0.004 USDT** (4,000 micro-USDT).
      A sell's fee is capped as below. A passive fill pays nothing, and no one is paid a rebate. An
      order is aggressive only in the batch it joined, so it pays at most once; a replacement
      (rule 5) is a new order and pays again if it fills in its own batch.
    - The exchange is the counterparty to every fill, so a fill is one order's result in one
      outcome: its lots and the clearing price. It has one fill record, which carries the fee
      actually charged: the fee of its batch's rule version for an aggressive buy, the capped
      amount below for an aggressive sell, and 0 for a passive fill.
    - **A buy** reserves the fee with its funds on acceptance (rule 6). The batch it joined
      ends its chance to pay, whatever the outcome: a fill takes the fee from the reserve; a
      clear that leaves it unfilled, a no-trade or a hold releases the reserve in the
      outcome transaction, before the queued requests (rule 4); an IOC buy's expiry releases
      it with the rest of its reserve. A passive order holds no fee reserve.
    - **A sell** pays its fee from the USDT its fill brings: `min(fee, price × lots)` for that
      order in that outcome, so a seller needs no USDT and is never charged more than it
      received.
    - **Changing an order.** Lowering a buy's size keeps its priority and its whole fee
      reserve until its batch's outcome. A replacement is checked as if the original order's
      reserve, fee reserve included, were already released; if it passes, the original is
      released and the new order reserves in full, fee included; if it fails, the original and
      all its reserves stay exactly as they were (rule 4). A cancel applied at once, alone or
      in a cancel-all, releases the order's whole reserve, fee included; a queued cancel
      leaves every reserve in place through the outcome, then releases what the order still
      holds. A cancel of an order already gone releases nothing.
    - The fee goes to the exchange's **fee account**, which holds the house's income and does
      not trade. The fee account rises by exactly the fees debited. The fee is part of the
      market rules, and a batch's rule version is fixed when it opens, before it takes an
      order. Changing the fee is a new rule version, made by a journaled operator event; it
      applies from the next batch to open, never to the open batch or a sealed one, so an
      order reserves and pays the fee of the batch it joined. Every snapshot holds the open
      batch's rule version and any version waiting for the next batch, and a restore between
      the operator event and that batch opening keeps both. It is in whole micro-USDT, so nothing is rounded.
    - Dark orders, with their own fee of 0.0015 USDT a fill, are a later spec.
8. **Priority: price, then batch, then pro-rata.** At the clear, orders on each side rank by:
    1. price, best first;
    2. the batch they were accepted in (or last lost priority in, under rule 5), earliest first.
       So at the same price, passive orders fill before aggressive ones;
    3. within the same price and batch, no account outranks another. Accounts share pro-rata
       (rule 10); only inside one account do its own earlier orders fill first.

    This is time priority between batches only. Inside a batch, arrival time gives one account
    no priority over another, on purpose: otherwise the speed race comes back. It orders only
    an account's own orders (rule 10). Each order's acceptance time is still
    recorded to the microsecond.
9. **Clearing price: volume first, then the aggressive side's price** (Rahul, 2026-11-03), with
   the Xetra auction rule (T7 Market Model §11.1.1) as the fallback. The candidates are the
   limit prices in the batch. `D(p)` is the total size of buys with limit ≥ `p`; `S(p)` is the
   total size of sells with limit ≤ `p`. The volume is `V(p) = min(D(p), S(p))` and the surplus
   is `D(p) − S(p)`.
    1. Keep the candidates with the largest `V`. If that `V` is 0, the outcome is a no-trade
       (rule 4).
    2. **Resting orders get the aggressive price.** For each of those candidates, allocate as in
       rule 10 and add up the price improvement that passive (resting) orders actually receive:
       for each resting order that fills, its filled lots times the distance from its limit to
       the candidate. Keep the candidates with the largest total. If that total is above 0 and
       one candidate is left, that is the price. Otherwise go on to step 3 with the candidates
       kept.
        - The tie-break never changes this total. Rule 10 shares lots only inside a group with one
          limit and one batch, so every order in the group has the same improvement per lot,
          and the group's lots add up the same whoever gets a left-over lot. So, given the
          sealed orders and the frozen reference, the candidate price does not depend on how
          exact ties are broken; there is a clearing price only if the batch clears.
        - When resting orders fill on one side only, this picks the price at the aggressive
          end, the limit of the marginal aggressive order. The aggressor pays its limit, and the
          resting maker gets the improvement. That is the market maker's protection against
          being sniped on a stale quote.
        - Only orders that fill count, so a resting order that does not fill cannot move the
          price through this step. `check/fuzz_unfilled.py` tests this on 31,252 random cases
          and finds no exception.
        - With no resting fills at any candidate (nothing resting, or resting orders outpriced),
          the Xetra steps below decide.
        - **Known trade-off (a cliff).** One resting lot that fills is enough to move the whole
          batch to the aggressive end. Example, reference 100: new buy 5 @ 101 and new sell
          5 @ 99 clear at 100; add a resting sell 1 @ 98 and they clear at 101. The seller who
          rested that lot gains on its new lots too. No buyer pays more than its own limit, and
          the resting lot had to sit through a whole batch where anyone could hit it. That is the
          liquidity the rule exists to reward. If certification shows this being used to shift
          prices, the fix is a minimum share: step 2 applies only when resting fills are at
          least a set share of `V`. That is an open question.
        - **This text is step 2 of rule versions 1 and 2.** Rule version 3 replaces it with the
          second-price step 2 below (owner's decision, 2026-12-31: "Second price proposal
          approved"). Old batches stay judged by this text for ever: it is not deleted, and no
          batch cleared under it is ever priced again (see "How a batch's rule version is
          decided").
    2. **Rule version 3: resting orders fill, the aggressor pays the best competing offer it
       beat.** Step 2 applies exactly when the text above applies: after allocating at each
       largest-volume candidate, one candidate `c` is left with a total resting improvement above
       0. If the resting orders that fill at `c` are on both sides, the price is `c`, as before.
       If they are on one side only (the passive side), the other side is the aggressive side and
       the price is set as follows.
        - Aggressive buys, resting sells: the price is the larger of (a) the highest limit among
          the sells that fill, and (b) the highest limit among the buys that fill less than their
          size, except a buy whose own account is the only account with a filled buy lot. With
          no such buy, the price is (a).
        - Aggressive sells, resting buys: the price is the smaller of (a) the lowest limit among
          the buys that fill, and (b) the lowest limit among the sells that fill less than their
          size, except a sell whose own account is the only account with a filled sell lot. With
          no such sell, the price is (a).
        - The price is never worse for the aggressor than `c`. Volume, eligibility, priority
          (rule 8), allocation (rule 10) and rotation (rule 11) are unchanged: at the new price
          the same orders fill the same lots, and if re-allocation at the new price would fill
          different lots the price stays `c`. One price still holds for the batch, and no order
          trades worse than its limit. When no resting order fills, or the candidates stay tied,
          steps 3 to 5 decide as before.
        - **Open questions of the proposal (`specs/001zzm-second-price-proposal.md`), answered
          as it recommended and shown to the owner with it:** adopt the second price; keep the
          cap "never above the version-2 price"; count every resting buy that fails to fill as a
          rival; exempt only a sole winning account's own part-filled orders; keep the version-2
          price when resting orders fill on both sides; decide any maker rebate later as a fee
          question, not in the price rule; accept the shill bid and the reverse cliff, with a
          guard only if the leaderboard shows an account pair doing it.
        - **Known trade-offs of rule version 3.** (1) Shill bid: a maker's second account can
          place a losing bid that becomes "the best bid beaten" and lifts the price the
          newcomer pays, never above the version-2 price. (2) Split accounts: a taker splitting
          its order over two accounts makes the second account a rival and pays that rival's
          limit instead of the quote; the rule cannot see account ownership. (3) Reverse cliff:
          one resting lot can move a batch from 100 to 99 and now hurts the maker (a seller
          resting one lot loses 1 on each of 50 lots). (4) Passing money between accounts still
          works with three accounts and moves less per lot. (5) Resting makers earn less than
          under version 2: the improvement now stays with the aggressor unless a rival bid
          sets the price higher.
    3. Of the candidates still kept after step 2, keep the ones with the smallest `|D − S|`.
    4. If every one left has a buy surplus, take the highest. If every one has a sell surplus,
       take the lowest.
    5. Otherwise set a range. With mixed surpluses, it runs from the highest candidate with a
       buy surplus to the lowest with a sell surplus. (`D − S` never rises as `p` rises, so
       this range is never empty.) With no surplus anywhere, it runs from the lowest candidate
       to the highest. The price is the frozen reference if it is inside the range, or else the
       range end nearest to it.
10. **Allocation.** Let `p*` be the clearing price and `V = V(p*)`. Only **eligible** orders can
    fill: buys with limit ≥ `p*` and sells with limit ≤ `p*`. Exactly `V` lots trade on each
    side, all at `p*`. Each side's eligible orders fill in priority order (rule 8) until `V` is
    used up. Where `V` runs out inside a group of equal priority, the group's accounts share
    it pro-rata by each account's total size in the group, rounded down to whole lots.
    Left-over lots go one each to the accounts with the largest remainders; exact remainder
    ties go by rotation (rule 11). Each account's lots fill its orders in the group earliest
    first, by sequence number. So splitting an order into several does not change what the
    account gets in total; it changes only which of its own orders fills.
11. **Tie-break: rotation.** An exact tie (accounts in one price-and-batch group whose
    remainders are exactly equal when lots are left over, rule 10) decides at most one lot per
    tied account. It is common between makers quoting the same round size. It is broken at the seal
    from the journal alone, with no randomness and no outside input, so no outcome waits for it.
    - **Rotation state.** Every account has one rotation number, the sequence number of a
      batch id (Records 2): the batch in which it last won a tied lot, or, if it never has,
      the batch in which it opened. All rotation state lies on the active chain, where
      sequence numbers alone order batches. It is kept for the life of
      the account, whether or not the account has open orders, and changes only as below.
    - **Ranking.** Tied accounts are ranked by rotation number, lowest first, then by
      account id. Each gets at most one left-over lot, because its remainder is under one.
      Only one side is ever rationed in a clear (`V` is the smaller side's total), so ties
      fall on one side.
    - **Frozen for the clear.** Every tie in a clear is ranked with the rotation state as it
      stood at the seal (it is in `C`). Working out
      candidate prices (rule 9 step 2) uses the same state and changes nothing. Only the
      final allocation changes it: each account that got a left-over lot while an account
      with exactly the same remainder did not gets the batch id as its new number, written in the outcome transaction. A no-trade or a hold changes nothing.
    - **What it gives up, disclosed.** The ranking is deterministic, so anyone who knows the
      rotation state can predict it, and a trader who knows its turn is coming could choose
      to quote then. Each account sees only its own number. The operator sees all of it, but
      cannot change it without a journal record. Holding back or reordering
      orders at the seal would steer a tie under any rule, random or not. Each request's
      receive time and acceptance time are journaled, so a held-back order shows as a gap,
      and the gaps are in the daily statistics. Several accounts get several turns; in
      certification nothing stops that, and identity checks (spec 2) limit it later.
    - **The alternative.** A public random beacon (drand) cannot be predicted, but its round
      must come after the seal is recorded, which adds seconds to every outcome or
      leaves the tied lots pending. Spec 1 keeps rotation; the beacon is an open question.
    - **Commitment and audit.** At the seal, the writer computes `C = SHA-256("fbx-seal-v2" ‖
      sealed state)` and puts it in the seal record. The sealed state is the batch id, the
      scheduled seal time, the rule version, the frozen reference (or a flag that it is absent),
      the rotation state of every account with an open order, and **every** open order (id,
      account id, side, price, remaining size, batch), in sequence-number order. The encoding
      is fixed-width big-endian integers, 16-byte ids and 24-byte journal positions for batch
      ids, pinned by published test vectors in the first PR, one of them spanning two
      generations. Replay rebuilds the book from the journal's accept, modify and cancel
      records and checks it equals the sealed state; a mismatch is an integrity breach,
      recorded and paged. That is how an auditor with the journal can confirm that no accepted
      order was left out of a batch. Spec 1 does not give participants a proof of inclusion;
      a later spec can add one.
    - **Decisions are records.** Every decision that depends on time or on outside data is
      journaled as its own record before the outcome is applied: no reference, collar and seal
      skipped. Replay and recovery read only these records and never re-decide.
12. **Worked cases.** These answer "what is the match price when the match size is less than,
    equal to, or more than the aggressive size". The reference is 102 unless stated. Prices are
    in whole USDT and sizes in lots, for reading. "b1" means accepted in batch 1. A continuous
    order book is shown for contrast only; we do not run one, and its result assumes the
    passive order arrived first.

    | Case | Book at the seal of batch 2 | `p*` and `V` | Fills | Continuous book would give |
    | --- | --- | --- | --- | --- |
    | A. Match size less than aggressive size | Sell 5 @ 100 (b1); buy 10 @ 105 (b2) | 105, 5: the resting sell gains most at the highest | 5 at 105; the buyer's other 5 rests at 105, keeping b2 | 5 at 100 |
    | B. Match size equal to aggressive size | Sell 10 @ 100 (b1); buy 10 @ 105 (b2) | 105, 10: the resting sell gains most at the highest, whatever the reference | 10 at 105 | 10 at 100 |
    | C. Passive size available (10) more than aggressive size (5) | Sell 10 @ 100 (b1); buy 5 @ 105 (b2) | 105, 5: the resting sell gains most at the highest | 5 at 105; the seller keeps 5, still b1 | 5 at 100 |
    | D. Aggressive order crosses several levels | Sells 4 @ 100, 4 @ 103, 4 @ 106 (b1); buy 10 @ 105 (b2) | 105, 8: `V` = 8 at 103 and 105; resting sells gain 28 at 105 vs 12 at 103 | 8 at 105 (both sellers get 105); the sell at 106 is not eligible; 2 rest | 4 at 100 + 4 at 103 |
    | E. Passive before aggressive at the same price | Sell 5 @ 100 (b1, A); sell 5 @ 100 (b2, B); buy 6 @ 105 (b2) | 105, 6: resting sell A gains most at the highest | A fills 5; B fills 1 and keeps 4 | if A, then B, then the buy arrive: A 5 and B 1, at 100 |
    | H. Batch volume (10) more than any one aggressive order (5) | Sell 10 @ 100 (b1); buys 5 @ 105 and 5 @ 104 (b2) | 104, 10: `V` = 10 at 100 and 104; the resting sell gains most at 104, the marginal buyer's limit | both buys fill 5 at 104 (the 105 buyer gets 1 of improvement); the sell fills 10 at 104 | 5 at 100 + 5 at 100 |
    | I. Mirror: resting buy, aggressive sell | Buy 10 @ 100 (b1); sell 5 @ 95 (b2) | 95, 5: the resting buy gains most at the lowest | 5 at 95; the buyer keeps 5 | 5 at 100 |
    | F. Same price, same batch, nothing resting | Sell 6 @ 100 (b2, A); sell 3 @ 100 (b2, B); buy 4 @ 105 (b2) | 100, 4: no resting orders, so the Xetra fallback (sell surplus, lowest) | pro-rata 2.67 and 1.33 gives 2 and 1; the left-over lot goes to A's larger remainder; A 3, B 1 | whoever arrived first |
    | G. Nothing resting, mixed surplus | Buys 5 @ 102, 5 @ 100; sells 5 @ 101, 5 @ 99 (all b2) | 101, 5 with reference 102 (100 with reference 98): Xetra fallback, range 100–101 | 5: the buy at 102 and the sell at 99 | depends on arrival order |
    | J. Resting on both sides | Resting buy 5 @ 99 and sell 5 @ 101 (b1); new buy 5 @ 101 and sell 5 @ 99 (b2) | 100, 5 with reference 100: no resting order fills at 99 or 101 (the new orders have price priority), so the Xetra fallback | the two new orders trade with each other at 100; the resting orders are not eligible at 100 | depends on arrival order |

    **The same books under rule version 3** (second price, owner's decision 2026-12-31). The
    table above is rules versions 1 and 2. Where the price differs, both prices are shown; every
    volume and every fill is the same under both.

    | Case | Version 1 and 2 `p*` | Version 3 `p*` | Why |
    | --- | --- | --- | --- |
    | A | 105 | 100 | the buyer pays the sell it beat |
    | B (reference 102, 98 or 110) | 105 | 100 | same |
    | C | 105 | 100 | same |
    | D | 105 | 103 | the highest sell that fills |
    | E | 105 | 100 | the highest sell that fills |
    | H | 104 | 100 | both buys pay the sell; the 104 buy fills in full, so it is no rival |
    | I | 95 | 100 | mirror: the seller gets the resting buy's limit |
    | F, G, J | 100, 101 or 100, 100 | same | no resting order fills on one side only, or none fills |
    | Owner's example: resting sell 1 @ 50,000; buys 1 @ 50,000 and 1 @ 50,500 | 50,500 | 50,000 | the winner pays the best bid it beat |
    | Newcomer buy 1 @ 101 or @ 110 against a resting sell 10 @ 100.10 | 101 or 110 | 100.10 | the quote |
    | Transfer: resting sell 10 @ 100, one account buys 10 @ 110 | 110 | 100 | the quote |
    | Cliff: resting sell 1 @ 98, same account sells 49 @ 99, buy 50 @ 101 | 101 | 99 | the highest sell that fills |
    | Three accounts each buy 10 @ 101 against a resting sell 10 @ 100.10 | 101 | 101 | each is the others' rival |
    | One buy 10 @ 101 and one buy 10 @ 100.50, same sell | 101 | 100.50 | the loser's bid |
    | Large taker: resting sell 5 @ 100, one account buys 10 @ 105 | 105 | 100 | its own part-filled order is not a rival |

    `check/clearing_cases.py` holds both columns as permanent vectors, and
    `check/second_price_compare.py` reproduces the full comparison.

    `python3 check/clearing_cases.py` recomputes every row, a limit-protection example and four
    published Xetra examples, plus Codex's attack (case K below the table). That is 20 books,
    plus eight rotation checks for exact ties and one two-batch carry-over check. For each one it asserts the price, the volume,
    every order's fill, equal bought and sold totals, that only eligible orders fill, that
    priority is respected, and that input order makes no difference. It also checks that an
    exact tie goes one lot per account in rotation order and rotates over batches, that
    splitting an order wins nothing, that only tie winners' numbers change, that a no-trade
    and the price search change nothing, and that a missing number is an error. All pass
    (exit 0). Four deliberate bugs (per-order pro-rata, no update, no rotation, groups
    mixing batches) each turn at least one check red. The script checks rules 9 and 10 only:
    the collar, outcomes, queued requests, the tie-break, balances and recovery are tested in Rust
    (Done when, items 1 to 3).

    Case K (in the script): a resting sell 5 @ 101 and new orders buy 5 @ 101 and sell 5 @ 99
    clear at 99, and adding a resting buy 1 @ 99 that does not fill leaves the price at 99.

    **What this means for each side, under rule versions 1 and 2.** When resting orders fill on one side, the batch price
    is the marginal aggressive limit. A maker whose resting quote is hit gets the aggressor's
    price, not its own, so sniping a stale quote earns the sniper nothing. An aggressor pays its
    limit, or less if it is not the marginal order (case H). So retail traders should treat
    their limit as the price they will pay; the page says this plainly next to the order
    form. Everyone in the batch still gets one price.
    **How a batch's rule version is decided (rule version 3).** The step-2 text a batch is
    cleared under is fixed by the record format of the generation in which the batch is sealed,
    read from the chain and nothing else: a batch sealed in a record-format-3 generation is rule
    version 3 and is priced by the second-price step 2; a batch sealed in a format-1 or format-2
    generation is rule version 1 or 2 and is priced by the text above, for ever. The `seal`
    record names the version (record format 2, section 9, as amended), and it is part of the
    seal's commitment. The live writer is the only place a spot price is computed: it clears a
    sealed batch under that seal's version. Replay, restore and every reader take the recorded
    price and fills as they are (spec 1 Records 4) and never compute a spot price again, so no
    old batch can change price. No binary release time, flag or configuration chooses a rule: a
    format-2 chain can never carry or accept a version-3 seal.
13. **What is public.**
    - **Before the seal: no indicative price** (Rahul, 2026-11-04). No price, volume or order
      of the open batch is computed for publication or shown; the page shows the next seal
      time and past results. Those past results include the previous batch's curves, which
      can show depth resting into the open batch (below). An indication would let a late order see
      where the batch will clear, while an early order gains no priority within its batch
      (rule 8), so it would pay to wait.
        - **Known gap against MiCA.** Art. 76(9) requires pre-trade data "on a continuous basis
          during trading hours", with no waivers, and RTS 2025/417 Annex I Table 1 row 3 names,
          for periodic auction systems, the price that would clear and its volume. Rahul chose
          to drop it; `prod-requirements.md` records the gap, which counsel or a launch outside
          the EU must clear. Rahul's view for the later multi-interval spec: 500 ms clears on
          the same book inform the 1-minute and 1-hour batches better than an indication would.
          In spec 1, with one interval, the latest public information is the previous batch's
          results.
    - **After each clear:** the price, the volume and the two curves: `D(p)` and `S(p)` of
      rule 9 at every candidate price, from the sealed book. `D(p)` is the demand curve, the
      total size of buys willing to pay `p` or more; `S(p)` is the supply curve, the total size
      of sells willing to take `p` or less. The price sits where they cross, so anyone can see
      why it was chosen. The curves carry no order or account id, but they are aggregate depth
      like any public depth view: a lone order at a price shows its size. Unfilled
      good-till-cancelled orders on them usually rest into the next batch, where they are
      passive and fill before any newer order at the same price (rules 7 and 8). Rahul
      (2026-11-04) wants that: resting orders earn time priority.
    - **Trade reports.** Each filled buy order gets one public trade report (the exchange is the
      counterparty, and the sells mirror the buys, so the reports' quantities sum to the batch
      volume `V`), with the fields of RTS 2025/417
      Annex II Table 2: time, asset, price, currency, quantity, venue, publication time and
      transaction id, plus the journal position (generation and sequence number, Records 2)
      of its outcome; its transaction id is the position of that buy's fill record. A no-trade or
      a hold has none.
        - **Execution time** is the timestamp of the outcome record (Records 2 and 4), stamped by
          the writer as it writes the outcome transaction, and it is the report's time field.
          Every time below is likewise a record's own timestamp. A transaction commits within 2
          seconds of its stamps or fails (`transaction_timeout`, Records 3), and nothing is
          served before the commit.
        - **The limit.** RTS 2025/417 Art. 4 asks for "as close to real-time as is technically
          possible and in any case within thirty seconds after the execution". The 30 seconds is
          the legal ceiling, not our target. Our target is that of the fill replies (Done when
          9): p99 under 1 second from the scheduled seal, and every report within 5 seconds.
        - **When outcome data is public.** Everything public about a batch's outcome (price,
          volume, curves, trade reports, `fetchTrades` and the page) becomes public at one
          moment: when the writer journals a "segment confirmed" record saying the primary
          bucket holds the outcome segment (Records 3). That is the same step as the fill
          replies, and its time is each report's publication time. The feed serves only batches
          with a committed confirmation, so a crash before it means nothing was served. The
          confirmation is itself archived with the next segment, so a restore keeps the
          original publication time. Until the confirmation the page shows "batch N:
          confirming". Each report keeps its transaction id, and a client that sees one twice
          keeps the first by id. Publishing never waits for the backup region (Rahul,
          2026-11-04, Records 3).
        - **Publication time** is when the venue releases the report: the confirmation's time,
          as a trading venue or APA stamps its own releases. It is not when a reader fetched it.
          If the public API is down, that is a venue incident, not a change to any report's
          publication time. Uptime monitoring outside the writer probes the feed every second
          and records each outage, of any length, with its start and end to within a second.
          The incident record lists every report for which the feed was down for the whole span
          from its confirmation to 30 seconds after its execution, so it was never reachable
          in time. A report is listed as uncertain if the start of that span is within 3
          seconds of an outage boundary (the probe's second plus up to 2 seconds for the
          confirmation to commit), or its end is within a second of one. An outage shorter than
          a second can fall between probes unseen; the record says the list covers only outages
          the probe saw. A report marked "time uncertain" (below) cannot be placed against an
          outage at all, since its stamps may be wrong. It goes on a standing "time uncertain
          reports" list, published with every incident record and in the daily statistics, and
          stays there until the on-call places it from other evidence, which is a recorded
          operator event. Whether a report on an unreachable feed counts as "made public" is
          for counsel; the list lets either answer be reported.
        - **Late reports.** The writer checks each report inside the confirmation's own
          transaction, so a crash cannot skip or repeat the check, and writes one record with
          both times when it fails. More than 30 seconds from execution to publication is
          "trade report late". From 28 to 30 seconds is "not proven on time": the confirmation
          can take up to 2 seconds to commit (`transaction_timeout`) before the feed, which reads
          the database directly, can serve it. Up to 28 seconds is on time, since the report was
          servable within 30. Normally only a records outage makes a report late, but any
          stall counts, in the writer, the database or the bucket. The 30-second alarm is outside the writer: monitoring
          reads the oldest executed but unconfirmed batch from the database and pages the
          on-call, whatever state the writer is in. API uptime has its own alarm.
        - **Clock faults.** Lateness is measured on the writer's monotonic clock, which no
          clock correction changes, when one writer process took both the execution and the
          confirmation (the normal case). If a restart came in between, no clock can be trusted
          across it, so the check uses the two wall-clock times and is always recorded as
          uncertain, marked "spans a restart". A report carries "time uncertain" if either
          stamp was taken during a clock fault (Records 7), if a writer restart came between
          its two stamps, or if the wall-clock and monotonic gaps between them differ by more
          than 1 ms, which means the clock was stepped in between.
        - **Losing the primary region.** Everything after the backup's recovery point is lost
          (Records 3, "What this gives up"), and spec 1 treats it as not having happened. A
          batch whose outcome was restored but whose confirmation was not is served again with
          the new writer's publication time and marked "may have been published earlier". A
          batch after the recovery point cannot be served, although its trades may have been
          public and its fills replied to. The recovery notice, on the feed and the status
          page, names the recovery point and chain hash, and says that every trade report
          whose position is not on the active chain is void, whatever its generation. The API
          lists the active chain (Records 3), so a client can check any report or reply.
        - A correction is published as a cancellation report plus an amended report (flags CANC
          and AMND).
    - **Never:** no endpoint, including admin, lists other accounts' open orders.
14. **No trading by us.** The operator never trades on the platform (MiCA Art. 76(5)). In
    certification only, the sample ccxt bot and other liquidity bots run on accounts labelled
    "certification liquidity" so people testing there have someone to trade with. Production refuses to
    start if any such account or the faucet is enabled.
15. **API.** REST over HTTPS, each request signed with HMAC-SHA256. A key is scoped to read or
    trade and can be limited to a list of IP addresses. Every reply carries a **watermark**: the journal
    position (generation and sequence number, Records 2) of the latest record it reflects. For
    a write, that is the record it created; for a read, the latest record applied to the state
    it read, even if the result is empty. Every reply also carries the active chain's newest
    generation, so a client that sees a new one refreshes the active-chain list (Records 3).
    A watermark validates a reply as of that position only; later changes are not in it.
    - **Reconciling.** The API also publishes the **backup position**: the latest record the
      backup bucket holds in an unbroken run, as the replication watcher sees it (Records 3).
      A reply at or before it can never be rolled back, since a recovery point is never
      earlier. `fbx-ccxt` and the page keep every reply until the backup position passes its
      watermark. They fetch the active-chain list and the backup position on every
      reconnect, on any error or timeout, on seeing a new generation, and at least once a
      minute, and recheck the replies they still hold. A reply whose watermark is off the chain
      is dropped and the affected orders and fills are read again. So a delayed old-region
      reply that arrives before any new-region reply is caught within a minute.
    - An account's own orders, in every reply that shows them, carry their priority batch
      (rule 8) and sequence number. An order-history endpoint lists every accept, modify,
      cancel, fill and expiry of the account's orders, each with its journal position, in
      journal order, for any range of positions, paged with no gaps between pages. With these
      an account can check its own fills.
    - `fbx-ccxt` subclasses `ccxt.Exchange` for one pinned ccxt version, with ccxt's standard
      error classes.
    - It supports `fetchMarkets`, `fetchBalance`, `createOrder` (good-till-cancelled and IOC),
      `editOrder`, `cancelOrder`, `cancelAllOrders`, `fetchOpenOrders`, `fetchMyTrades` and
      `fetchTrades`.
16. **Certification vs production.** Both run the same build. The config has a reviewed schema,
    and each key is marked **shared** or **per environment**. The market rules, batch timing,
    limits, collar and record settings are shared; hostnames, secrets and integrations (such as
    the faucet now, or custody later) are per environment.
    - A test fails if a shared key differs between the two config files.
    - Production refuses to start with the faucet or any certification liquidity account
      enabled.

## Records, sessions and snapshots

The design targets the strictest rule in `prod-requirements.md`. It is not a compliance opinion:
counsel reviews it before any licence application.

1. **Every event is a record.**
    - Account events: created; login; logout; failed login; session expired or revoked; second
      factor added or removed; API key created, used from a new IP address, or revoked.
    - API activity: one line per request (key id, endpoint, result, IP address), in the access
      log.
    - Order events: accepted, rejected (with reason and the client order id), modified,
      cancelled (by the user, cancel-all, IOC expiry or the operator).
    - Batch events: seal (batch id, the commitment `C`, the frozen reference, the rule version),
      clear (price, volume, curves), hold (collar or no reference).
    - Money events: each fill with its transaction id and fee, each balance or reserve change, each
      faucet credit.
    - Operator events: config change, operator action, clock sample.

    "Sessions" covers both meanings. Login and API sessions are recorded through account events
    and the access log. Trading sessions (batches) are recorded through batch events. Session
    tokens and passwords are never written to records.
2. **Fields.** Every record has:
    - a journal position: the **generation** and a sequence number, gapless along the chain.
      A generation starts at launch or at a primary-region recovery (Records 3) and is named
      by a random 128-bit id drawn when it starts, so it never depends on a clock and is never
      reused, even if a recovery's own records were later lost. A record is named by both
      parts, so a record lost in a region loss and a new record with the same sequence number
      are never confused. A new generation continues the sequence numbers from its parent, so
      along the active chain the sequence number alone orders positions. Transaction ids and
      batch ids are positions too, encoded as the 16-byte generation then a big-endian 64-bit
      sequence number;
    - a UTC timestamp to the microsecond, as `YYYY-MM-DDThh:mm:ss.ffffffZ` (RTS 2025/416 Annex
      Table 2 field 8);
    - the account's pseudonymous id;
    - the SHA-256 hash of the previous record, so any change breaks the chain.
3. **Acknowledged in one region, copied to a second** (Rahul, 2026-11-04: "records first in a
   single region before publishing; backup streaming to another region is a separate
   process"). A record is acknowledged only when it is in both of these places, in the primary
   region:
    - **Database:** Amazon RDS for PostgreSQL Multi-AZ, which commits each write to a
      synchronous standby in a second availability zone. The journal's database role can insert
      but cannot update or delete.
    - **Primary write-once bucket:** every 250 ms, and right after every outcome record, the
      writer puts the records since the last put into a segment file in the primary region's
      bucket, which S3 stores across at least three availability zones. One segment is in
      flight at a time: while it uploads, new records wait for the next cut, so slow storage
      makes segments larger, not more numerous.
    - **Only then the reply and any public data.** Replies wait up to 250 ms for their segment,
      plus the upload. That does not affect which batch an order joins, which the writer's
      acceptance sets.

   **Backup region.** A separate process copies every segment and snapshot to a write-once
   bucket in a second region: S3 Replication with Replication Time Control, which copies Object
   Lock objects with their retention to a destination that also has Object Lock. AWS designs it
   to copy most objects within seconds, with an SLA of 99.9% within 15 minutes. Nothing in
   trading waits for it.
    - **Watching it.** A replication watcher outside the writer reads each new segment's
      replication status from S3 (pending, completed or failed) every 10 seconds, and pages
      the on-call when a segment has been pending for more than 60 seconds or has failed. S3's
      replication events for failures and for the 15-minute threshold also page, and a watcher
      that stops reporting pages by its missing heartbeat.
    - **Failed copies** do not retry on their own: the on-call re-copies them with S3 Batch
      Replication, a recorded operator event. If the backup region is down, trading continues;
      pending objects copy when it returns, and failed ones by Batch Replication.

   **What this gives up.** Losing an availability zone, or the primary bucket for a while, loses
   no acknowledged record. Losing the whole primary region loses everything after the backup's
   **recovery point**, the last record it holds in an unbroken, verified chain (below):
   accepted orders, cancels, balance and account changes, fill replies and public trades.
   Normally that is the last few seconds. There is no fixed maximum: the watcher pages at 60
   seconds, but a long replication outage leaves the window open until someone acts. Before
   2026-11-04 the spec waited for both regions; Rahul chose one region so that replies and
   publishing wait only for it. Applying the same gate to fill replies is our reading of
   "before publishing": a fill reply tells someone outside that a trade happened, as the public
   feed does.

   **Records outage:** when the oldest record not yet in the primary bucket is more than 5
   seconds old, every new request (cancels included, since none could be acknowledged) is
   rejected with "records unavailable", seals stop, and the on-call is paged. The open batch
   stays open with its orders, IOC included; each scheduled time missed is journaled as "seal
   skipped" and archived with the backlog. The page and API show "trading paused: records
   unavailable". When the backlog is in the primary bucket, requests are taken again and the
   next scheduled time seals. If the primary region is lost instead, recovery is as in "Losing
   a region" below; the new writer cannot know what happened after the last restored record and
   does not claim seals were skipped.

   **Archive protocol.**
    - A segment's key is its generation and first sequence number (`<generation>/<first
      sequence>`). Its bytes are fixed by its records, and S3
      checks each upload against its SHA-256 checksum.
    - Every put to the primary bucket is a conditional write ("create only if the key is
      absent", `If-None-Match: *`). Its policy requires that header on every put and denies
      deletes. S3 would otherwise let a write through after a delete marker. So a segment key
      can be created once, and no second writer can replace it. The backup bucket accepts
      writes only from the replication role and also denies deletes.
    - An integrity check lists every object version in both buckets every hour. A delete marker
      or a second version under any key counts as an integrity breach. So does a primary
      object older than 15 minutes that is missing from the backup or differs from it, except,
      after a backup replacement, objects older than the replacement while the Batch
      Replication job copying them is still running; once the job reports done, any of those
      still missing is a breach too. Orphans listed in a "region loss recovery" record are
      never expected in the backup. The same check walks the backup's chain onward from the
      last **verified checkpoint**, record by record, and journals a new checkpoint (position
      and hash) at the end of the unbroken run it finds. The first checkpoint is launch.
    - The writer retries the same key with the same bytes until the primary bucket confirms
      it. It never starts the next segment before then. So the acknowledged records are exactly
      the unbroken run of segments present in the primary bucket.
    - **One writer at a time.** The writer holds a lease row in the database with an epoch
      number.
        - Every journal transaction first reads the lease row with `SELECT … FOR SHARE`, which
          holds a row lock until the transaction ends, and checks that the row shows this
          writer's epoch and is unexpired. If not, the transaction fails and the writer stops.
          A writer also checks its lease before each reply.
        - A takeover is `UPDATE` of the lease row to a new epoch. That needs an exclusive lock,
          so it waits until every in-flight journal transaction has committed or aborted. No
          old-epoch transaction can commit after a takeover. The new writer reads the journal
          tail only after its takeover commits.
        - Writer transactions have a 2-second `transaction_timeout` (PostgreSQL 17) by default,
          so a stalled old writer cannot block a takeover for long. A session can change its own
          timeout, so a takeover that has waited 5 seconds also ends the writer sessions that
          block it and whose transactions are older than 2 seconds; a takeover is therefore
          blocked for at most about 5 seconds. Writers write only through database functions that
          check the lease and the chain themselves (2026-11-05, for Rahul's review at milestone 2).
        - Segments are defined in the database: each is a row (first and last sequence number,
          end hash), committed under a valid epoch before any upload. A segment's bytes come
          only from its rows. So any writer uploading a given segment produces identical bytes
          under an identical key. A refused conditional put is treated as success only if the
          existing object's checksum matches.
        - A new writer starts only after the old lease has expired.
        - It then reconciles before writing anything: it reads the primary bucket and the
          database tail, and takes the unbroken run present in the primary bucket as the truth.
          Database records past the run are re-written as segments only if they extend the
          chain.
        - An old writer that comes back fails its first journal transaction on the epoch check
          and stops. It cannot define a new segment, and any segment it was still uploading has
          the same bytes a new writer would upload.
        - Two different objects under one key, which conditional writes should make impossible,
          are recorded as an integrity breach. Trading stops and the on-call is paged.
    - Records in a segment that never reached the primary bucket were never acknowledged. A
      client that retries with the same client order id gets an answer from the journal, not a
      duplicate order.
    - **Losing a region.**
        - **Backup region:** trading continues. The on-call designates a replacement backup
          bucket in a third region, a recorded operator event, points the live replication rule
          (with Replication Time Control) at it for new objects, and copies the existing objects
          with S3 Batch Replication from a manifest of active-chain objects only, so orphans
          from an earlier recovery never reach it. The watcher then covers the new bucket.
        - **Primary region:** trading stops. The on-call runs the failover runbook, each step a
          recorded operator event:
            1. **Find the recovery point.** In the backup bucket, walk the active chain
               (below) from the newest verified checkpoint, record by record, and stop at the
               first gap or mismatch: the last good record is the recovery point. Then take the
               newest snapshot whose position is at or before it and whose hash matches the
               walk; a snapshot past the gap is never used. Segments past the point, and every
               segment off the active chain, are kept (they cannot be deleted) and listed as
               orphaned, never replayed.
            2. **Promote the backup.** Its bucket policy becomes the primary policy (conditional
               puts by the writer role only), a new database is built from the snapshot and
               segments, and live replication with Replication Time Control starts to a new
               backup bucket in the standby third region, where every person's KMS key already
               has a replica (Records 6). A new standby region is then chosen; keys made after
               the failover get replicas there, and older keys keep the two replicas they have. S3 Batch Replication copies the existing
               objects from a manifest that lists only those on the active chain, so orphans
               never reach the new backup and cannot come back in a later recovery.
            3. **Fence the old region.** IAM is global, so this works while the old region is
               down: the writer role loses every right on the old primary bucket, and AWS's
               "revoke active sessions" denies every request from sessions issued before the
               fence, so an old writer still running with live credentials is refused too. An
               old writer may still commit to its old database, and one that put a segment
               just before the fence could still try to reply. So the network is fenced too:
               clients and the public reach the venue only through one global front (Amazon
               CloudFront), and the regional servers accept connections only from it: from its
               origin-facing address list, and only with a secret origin header that this
               distribution alone sends, so another distribution cannot reach them. The front
               caches nothing from the API or the feed (a no-cache policy on every venue
               path); only the page's static files are cached. No client ever holds a connection to a region. The
               runbook's first action, before step 1, points the front at a static "trading
               paused" response; step 3 later points it at the new region. The old region's
               servers are terminated as soon as it is reachable.
            4. **Record it.** The new writer starts a new generation with a fresh random
               id. Its first record is the "region loss recovery" record: it names its
               parent (the recovery point's position), the chain hash there and the orphaned
               segments, and it chains from that hash. Its sequence number follows the recovery
               point, and its segments go under the new generation's key prefix, so they never
               meet an orphan's key. The writer opens paused.
            5. **Resume.** Correctness does not rest on timing. A reply or report whose
               watermark (rule 15) is off the active chain is void, whenever a client receives
               it; the notice and the API's active-chain list say which positions those are.
               One whose watermark is on the chain reflects only records up to that point,
               which are all on the chain, so it stands even if it came from the old region.
               The wait only makes such replies rare: the distribution makes one origin
               connection attempt, with origin read and response completion timeouts of 15
               seconds, and the runbook waits until CloudFront reports the first switch as
               deployed at every edge, then 15 seconds more. Then publish the notice (rule 13)
               and resume. The target is
               within 1 hour (Records 6).

          **The active chain.** Each generation after launch begins with a recovery record that
          names its parent position and the chain hash there. The walk starts at a verified
          checkpoint and reads records in sequence order. At a position that some later
          generation names as its parent, with a matching hash and its first record present,
          the walk moves to that generation; if several do, the one created last, which is the
          one whose recovery record names the others' generations as orphaned. A generation
          whose first record is missing, or whose parent was never reached, is off the chain.
          The walk ends at the first gap or mismatch. The public API lists the active chain's
          generations and branch points.

          Spec 1 treats the active chain as the record: orders, cancels and fills off it did not
          happen. Every reply and trade report carries its journal
          position (rule 15), so each participant can tell which of its replies are off the
          active chain. A client order id from after it is unknown to the
          journal, so a retry places a new order; clients should reconcile by journal position
          first. Making
          participants whole is settlement, spec 3.
4. **An outcome is atomic.** The outcome record and everything it causes (every fill, balance
   and reserve change, IOC expiry and queued request) are written in one database transaction,
   with the outcome record first and the queued requests last, in writer order. Between
   them, in this fixed order: the fill records by order id (an order's id is its acceptance
   position, so this is acceptance order), then rotation changes by account id, then IOC
   expiries and fee reserves released by order id, then balance changes by account id, USDT
   before BTC. So each record's position, and each trade report's transaction id, depends
   only on the sealed state, never on the order of anything in memory.
   Segments are cut only between transactions, so one transaction is never split across two
   segments. On restart, a sealed batch with no outcome record gets its outcome computed again
   from journaled records only: the sealed state and the decision records of rule 11. The result
   is identical. A batch that already has an outcome record is never computed again.
5. **Write-once copy and outside anchor.**
    - Both buckets are Amazon S3 with Object Lock in compliance mode and 7-year retention, in
      two regions. The writer writes the primary directly; S3 Replication fills the backup
      (rule 3).
    - Each segment lists its first and last sequence numbers and the chain hash at its end.
    - The latest chain hash is published on the public API every second, so outsiders can keep
      copies. A later rewrite of the chain would then contradict what they hold.
    - Cohasset Associates has assessed S3 Object Lock for SEC 17a-4(f), FINRA 4511 and CFTC 1.31.
      That covers the storage only. Capturing the records, read-only access for every human,
      retrieval, and any designated-third-party duty remain ours.
    - Segments stay in a storage class that reads back in seconds for all 7 years. Legal holds
      use Object Lock legal hold.
6. **Snapshots and restore.**
    - **Snapshots:** every hour and at 00:00 UTC, the full state (balances, reserves with
      each open order's fee reserve, open orders and their priority, every account's rotation
      number, the fee account, and each client order id's first answer, rejections included)
      is written to the bucket. Each snapshot is tagged with the last
      journal position and chain hash it covers.
    - **Restart:** the server finds the active chain (Records 3, "The active chain"), loads
      the newest snapshot whose position and hash lie on it, then replays the chain after it.
      The replay holds one window of records, not the chain; a long one ends in a new snapshot
      (plan 1zzp).
    - **Identity store:** every identity change is also a journal event, carrying the identity
      data encrypted under that person's own KMS key. The identity store can therefore be
      rebuilt from the buckets alone. Each person's key is a multi-Region KMS key, made with
      replicas in the backup region and in a standby third region at the moment it is
      created. So a restore in the backup region, and the failover's new backup in the
      standby region (Records 3, step 2), need nothing from the primary region's KMS.
    - **Targets:** losing an availability zone loses no acknowledged record; losing the
      primary region loses everything after the backup's recovery point (normally seconds; no
      fixed maximum; paged at 60 seconds of lag); service is back within 1 hour.
    - **Drill:** every week, a restore from the backup bucket alone into an empty account in
      the backup region runs automatically, and the result goes on the status page.
7. **Clocks.** The server syncs, with chrony, to the Amazon Time Sync Service's NTP endpoint
   (169.254.169.123) and nothing else: no other server, no PTP hardware clock and no local leap
   table. chrony reports its own error estimate. Once a minute, and whenever the clock's state changes, a clock sample (offset and error) is journaled; the writer also reads the error before every seal. If the
   error goes above 1 ms or sync is lost, new orders and modifies are rejected and seals stop
   (each scheduled time journaled as "seal skipped: clock") until it recovers, and the on-call
   is paged. A leap second that chrony announces (leap status "Insert second" or "Delete
   second") counts as lost sync, for as long as chrony reports it: the endpoint smears leap
   seconds and never announces one (EC2 User Guide, "Set the time reference on your EC2
   instance"; only the PTP hardware clock follows UTC's leap seconds), so an announcement means
   the clock is not on that source, and the fault lasts until the source is fixed. During a leap
   smear the server's time, and so every record time, follows the endpoint's smeared time, up to
   half a second from UTC at the leap; chrony's bound is against that source. The local Compose
   stack uses the public NTP pool, so it does not meet the endpoint-only source requirement; a
   leap announcement still counts as lost sync there. No batch is sealed on an untrusted clock. A batch sealed just before the fault
   still gets its outcome a few milliseconds later, and that record carries the clock error, so
   its execution time is marked as untrusted rather than hidden. Its trade reports carry "time
   uncertain" (rule 13). Cancels and cancel-all are
   still taken during a clock fault, so makers can pull quotes. The 5-second records check uses
   the monotonic clock; lateness of a report is computed from its two stored times (rule 13). We use the MiFID business-clock rules (Delegated Regulation (EU)
   2025/1155) as the model. Whether they bind this venue is for counsel.
8. **Personal data.**
    - Names, emails and IP addresses live in the identity store, encrypted at rest with AWS KMS.
      The journal holds only pseudonymous ids.
    - The link from pseudonymous id to identity is kept as long as the records are. That keeps
      the records usable, and GDPR Art. 17(3)(b) allows it where a legal duty applies.
    - An erasure request deletes everything not covered by such a duty, and the decision is
      itself recorded. Where erasure is allowed, deleting the person's KMS key and all its
      replicas makes their encrypted identity events in the write-once buckets unreadable
      (crypto-shredding).
9. **Export.**
    - `records/rts-2025-416-fields.csv` is a copy of every field number and name in RTS 2025/416
      Annex Table 2. Each row names the record field that supplies it, or "not applicable" with
      a reason.
    - A test fails if any Annex field number is missing from the file, or if a supplied field is
      empty in a sample export.
    - Any time range exports as JSON lines, and one day exports in under an hour. The regulator's
      own format (for MiCA, ISO 20022 JSON) is spec 5.

## Engineering rules for this spec

- Follow the [Microsoft Pragmatic Rust Guidelines](https://microsoft.github.io/rust-guidelines/):
  its M-STATIC-VERIFICATION lint set is in the workspace `Cargo.toml` at `deny`, not the
  guideline's `warn`, so a lint stops a plain local `cargo build`, `cargo clippy` or
  `cargo doc`, not only CI. CI's clippy run over all targets and its doc run also fail on
  any other warning, and CI runs rustfmt, cargo-audit, cargo-udeps and cargo-hack. `unsafe`
  is forbidden. One lint is moved, not dropped (2026-11-05, for Rahul's review at milestone 2):
  `clippy::multiple_crate_versions` is allowed because no async stack builds with one version
  of every crate, and `cargo deny check` (bans at `deny`, for the Linux target) enforces the
  same rule instead, with each exception named in `deny.toml` with its reason.
- Edition 2024; mimalloc in binaries.
- Errors are structs per crate (M-ERRORS-CANONICAL-STRUCTS); binaries may use anyhow.
- Logs go through `tracing` with message templates and `component.operation.state` event names.
- Money and ids are newtypes with checked arithmetic and no `as` casts.
- Tests check outside ground truth where it exists, such as the exchange rulebooks we copy.
- `///` doc comments are allowed (Rahul, 2026-11-04); other code comments stay out.
- The matching core is one crate that does no I/O and reads no clock. Time, the seal schedule
  and the reference price come in as inputs, which is what makes replay exact.
- Identity uses an existing identity server, Ory Kratos or Keycloak, chosen in the first PR.
- Tests run in two places:
    - Every PR: local Postgres 17, and MinIO with Object Lock in place of S3. MinIO stopped
      publishing images in October 2025 and is archived, so its last release,
      `RELEASE.2025-10-15T17-29-55Z`, is built from source. Target under 15
      minutes on GitHub-hosted runners, measured from the first PR.
    - Nightly: the real AWS services, reached with short-lived GitHub OIDC credentials, using a
      test bucket with 1-day retention so test objects expire.
- Size: the target is at most 15,000 lines of non-test Rust, counted by `tokei` over
  `crates/*/src`.

## Out of scope

Real money, identity checks, account recovery, custody, deposits and withdrawals, surveillance
(specs 2 and 3); FIX, streaming data, drop copy, hot standby, load tests, DORA controls
(spec 4); regulator report formats and the licence (spec 5); phone apps, dark orders, more
pairs, market orders.

**Later: several intervals on one book.** Rahul wants, later, seals every 500 ms, every
minute and every hour on the same book. That is a change to the market model, not a setting, and its spec must
decide: which seals an order joins (does a 500 ms order also join the hourly seal?); how
passive and aggressive (rule 7) and batch priority (rule 8) work across schedules, which also
changes rule 9's price; IOC expiry; the order of two seals due at the same moment; and the
reference for an hourly book, which will usually be Coinbase because the last clear is older
than 10 minutes.
Rahul's view (2026-11-04): the 500 ms clears are better than an indicative price
for the 1-minute and 1-hour batches. Spec 1 only avoids hard-coding the minute: the interval is config, a batch id
is the seal's journal position (on the active chain, its sequence number orders it), and the core takes the seal time as an input. The full system
is tested at 500 ms (Done when item 9); the 1-hour interval is tested in the core only, with
the clock as an input.

## Done when

1. **Clearing tests** pass in Rust, with the same assertions as `check/clearing_cases.py`. They
   cover:
    - every worked case in rule 12;
    - Deutsche Börse's published Xetra examples that use only limit orders: 1, 2a, 3a and 7
      (T7 Release 14.1 Market Model §11.1.2), with every order in the current batch so the
      Xetra fallback applies;
    - the collar hold;
    - a partly filled order that rests into the next batch fills before a newer order at the
      same price (rules 7 and 8; `carry_case` in the script);
    - pro-rata by account and exact ties by rotation (rules 10 and 11): a split order wins
      nothing, one lot per tied account, numbers updated only by the final allocation, and
      unchanged by holds and no-trades;
2. **Property tests** pass on random books:
    - every filled buy has limit ≥ `p*`, and every filled sell has limit ≤ `p*`;
    - bought equals sold equals `V`;
    - no order fills while a higher-priority order on its side is left unfilled;
    - no balance goes negative, and each asset's total is conserved: every account's available
      plus reserved funds, each reserve counted once, plus the fee account, which rises by
      exactly the fees debited;
    - an aggressive order pays the fee once per batch it fills in, a passive fill pays
      nothing, a maker that splits its size into many orders gains nothing, two aggressive
      orders that match each other both pay, a buy that does not fill in its batch gets its
      fee reserve back (after a clear, a no-trade, a hold, an IOC expiry or a cancel), a
      queued cancel keeps the fee reserve until the outcome, a refused replacement leaves the
      original's reserves as they were, a sell whose proceeds are under the fee pays only its
      proceeds, and all of it replays and restores from a snapshot to the same balances and
      first answers; a fee changed by a new rule version is reserved, charged, recorded and
      replayed at the new amount from the batch it names on; after a region-loss recovery, a retry of a client order id whose
      rejection for funds is on the restored chain gets that rejection even after a deposit,
      and one whose answer was lost with the orphaned tail is treated as new;
    - with the sealed state and `C` fixed, the result does not depend on the order
      in which orders are listed in memory;
    - inside a batch, arrival order gives no priority between accounts: two batches that differ
      only in arrival order give the same price and the same total fill per account, except
      where rotation ranks an exact tie; only which of one account's own orders fills may
      change;
    - the price does not depend on the rotation state (`check/fuzz_tie_price.py`, which fails
      if tie groups mix batches);
    - in a book whose resting orders do not cross, removing a resting order that did not fill
      never changes a price that step 2 of rule 9 decided;
    - the same journal replays to the same result.
3. **Crash and restore tests** pass:
    - an order just before the seal lands in this batch, and one just after lands in the next;
    - Rahul's example runs as written, with a 1-minute interval: an order accepted at second 1 and cancelled at
      second 15 takes no part in the seal at second 60; a cancel of a sealed order is queued
      and applies before the next seal; a queued modify after a partial fill is rejected with
      "order changed by fill";
    - a repeated client order id places one order;
    - a server killed at each step (after the seal, inside the clear transaction, after commit
      but before the reply) restarts with each fill exactly once;
    - once replication has caught up, a restore from either region's bucket alone gives the same balances, book, rotation
      numbers and identity store, including an account whose last win came before the
      snapshot and which had no open order at the time;
    - a collar hold and a missing reference each end the batch in a hold; queued cancels and modifies then apply in writer order, a
      failed modify leaves the original order unchanged, and IOC orders expire;
    - a crash during a primary bucket write recovers with no acknowledged record lost and no
      forked segment;
    - with the backup region blocked for 10 minutes, trading continues, the watcher pages
      within 70 seconds, failed copies are re-copied by Batch Replication, and the hourly
      check then finds every primary object in the backup; a stopped watcher pages by its
      missing heartbeat;
    - losing the primary region, with a middle segment missing from the backup and a
      snapshot newer than the gap: recovery uses the newest snapshot on the chain, stops at
      the gap, lists later segments as orphaned, starts generation 2 with one "region loss
      recovery" record naming the recovery point and chain hash, and opens paused; after
      promotion the writer writes past an orphan's sequence number with no key clash, its
      replies and reports carry the new generation, and replication to the new backup works;
      an old writer started in the old region is refused; a restart after that finds the
      active chain and ignores the orphans; a second recovery whose backup lost the first
      recovery's records still starts a generation never used before, and voids every report
      off the new active chain; a snapshot newer than a gap is not used; a writer still running
      in the old region when it returns, including one that put a segment just before the
      fence, gets no new request through the front or another CloudFront distribution; a
      delayed old-region `fetchOpenOrders` reply that reflects a lost cancel of a retained
      order carries a watermark the active-chain list marks void, while one that reflects
      only retained records stands; `fbx-ccxt` given that delayed reply before any
      new-region reply drops it within a minute; a reply already rechecked before the loss
      but after the backup position is still held, and is dropped once the recovery shows it
      off the chain; a restore in the backup region with the
      primary region's KMS denied rebuilds the identity store; no API or feed response is served from the front's cache; replacing the backup after a
      recovery copies no orphan; the new backup holds no orphan, and a later recovery whose
      backup lost the first recovery record ends at the first recovery point without
      replaying the old tail; an exact tie
      across a recovery ranks pre-recovery rotation numbers below new ones;
    - replacing a lost backup region copies both the existing objects and objects created
      after the replacement;
    - a writer whose lease has expired fails its next transaction and stops; two writers
      uploading the same segment produce identical objects;
    - after a crash with a sealed batch and no outcome record, the restart computes the
      outcome from the journal alone, and replay gives the same result;
    - a chain hash that differs from the published one is reported, naming the first bad
      record.
4. **Records tests** pass:
    - the journal role has no update or delete grant;
    - deleting a locked segment is refused, by MinIO on every PR and by S3 nightly;
    - when the oldest record not in the primary bucket is more than 5 seconds old, new
      requests (cancels included) fail with "records unavailable" and seals stop; no reply and
      no public outcome data goes out before its segment is in the primary bucket, and none
      waits for the backup;
    - a clock error above 1 ms rejects new orders and modifies, stops seals, still takes
      cancels, and lets an already sealed batch get its outcome;
    - the RTS 2025/416 field file is complete;
    - the production config rejects the faucet and every certification liquidity account.
5. **Transparency and confidentiality tests** pass:
    - each filled buy order gets exactly one trade report and a sell fill none, the reports'
      quantities sum to `V`, and their transaction ids are the same when the batch's orders
      are listed in another order and when the outcome is computed again; each report carries
      the Annex II fields with the outcome record's timestamp as its time; a no-trade and a
      hold publish none; no report is public before the outcome segment
      is in the primary bucket, and a crash between confirmation and replies publishes each report
      exactly once (timing is item 9);
    - with fills in the batches just before it, the primary bucket kept unwritable for 60 seconds stops
      seals and rejects requests once the oldest unarchived record is 5 seconds old; nothing
      about those batches is public before the bucket returns; the on-call is paged when the
      outage starts (Records 3) and again by the 30-second unconfirmed-batch alarm (rule 13); after the bucket returns each report is published once with its transaction id
      unchanged and gets one "trade report late" record with both times, also when the writer
      is killed during the outage (the check is then recorded as uncertain, "spans a
      restart", and the reports carry "time uncertain") or just after the confirmation commits (the result already recorded stands); trading resumes at
      the first scheduled time after the backlog is in the primary bucket;
    - losing the primary region after some confirmed batches were not yet copied keeps the
      restored publication times, marks and lists restored batches whose confirmation was
      lost, and names the last restored record;
    - a wall-clock step of 2 seconds between execution and confirmation leaves the lateness
      result unchanged and marks the reports "time uncertain"; a writer restart in between records an uncertain check; with the
      public API down for 40 seconds, the incident record lists exactly the reports whose span
      from confirmation to deadline lies inside the outage, and not a report confirmed 5
      seconds before its end;
    - before the seal, no indicative price or volume and no order of the open batch is public
      on the page, the API or `fetchTrades`, while past results, including the previous
      batch's curves, are (rule 13);
    - a writer stalled for 35 seconds between an outcome and its confirmation gives one
      "trade report late" record and a page;
    - the published curves equal `D(p)` and `S(p)` recomputed from the sealed state, and hold
      no order or account id.
6. **End-to-end test** in CI: a Playwright browser signs up, places and cancels an order, then
   places one that fills against the sample ccxt bot. Both fill at the printed price, and the
   balances add up.
7. **Static checks** pass in CI: the guideline lint set at `deny`, with any other clippy or
   rustdoc warning as an error, rustfmt, cargo-audit, cargo-udeps and cargo-hack.
   `check/lints_deny.py` proves a planted lint fails a plain build, clippy and doc run with no
   flags.
8. **Live:** the certification environment runs at a public HTTPS URL on AWS (CloudFront in
   front of one EC2 instance, RDS Multi-AZ, S3 in two regions). The sample bot, installed from a clean virtualenv on a laptop, trades
   against it.
9. **Seal speed** is measured, not assumed.
    - **Workload:** a generator with a pinned seed keeps 10,000 open orders from 200 accounts
      and sends 1,000 new orders and 500 cancels a second, priced so that each batch fills
      between 2% and 10% of open orders. It runs at a 500 ms interval for 10 minutes: 1,200
      scheduled seals.
    - **Measured per seal, from the scheduled seal time:** (a) the outcome transaction
      committed in RDS; (b) the outcome segment confirmed in the primary bucket; (c) the last fill
      reply sent; (d) the last trade report published. Also measured: (e) each segment's copy
      to the backup region.
    - **Pass:** every scheduled seal runs (no "seal skipped" record), every expected reply
      and trade report goes out within 5 seconds, and over all 1,200 seals p99 of (a) is under
      100 ms and p99 of (b), (c) and (d) is under 1 second. (e) is reported against a
      60-second objective for the backup; missing it fails that objective, not the run, and
      the report shows trading went on. The report also gives p50, p99.9, the maximum, and the
      upload backlog and reply queue depth over time. Any miss fails the run.
    - **Slow storage:** a second run adds 1 second to every upload to the primary bucket for 30
      seconds, which keeps the oldest unarchived record under the 5-second outage limit. Seals must keep to schedule, no reply or trade report may go out early or be
      lost, every trade report is published within 30 seconds of its scheduled seal (stricter
      than the legal limit, which runs from the later outcome record), and the backlog must
      clear within 30 seconds after the delay ends. The report shows the cost.
    - **Where:** nightly on the certification host against RDS and the two S3 regions. Every
      PR runs the core alone (no I/O) on the same workload and fails if p99 seal compute is
      over 10 ms. These targets are measured objectives; if the first nightly run misses them,
      the numbers come back to Rahul before any are changed.

## Open questions for Rahul

- Is BTC/USDT the right pair, and Coinbase the right reference price?
- Certification seal interval: 1 minute (recommended, so people trading by hand have time to
  act), or shorter from the start? Any value from 500 ms to 1 hour is
  config and tested (rule 1).
- Exact ties: rotation (recommended; instant and predictable, rule 11), or a public random
  beacon (unpredictable, but every outcome or the tied lots wait seconds for it)?
- Rule 9 step 2 has a cliff: one resting lot that fills moves the whole batch to the aggressive
  end. Keep it as written for spec 1 and watch certification (recommended), or add a minimum
  resting share now?
