# Spec 001zzm: second-price clearing for resting quotes (proposal, not for merge)

Status: approved by the owner on 2026-12-31 ("Second price proposal approved") and folded into spec 1 rule 9 as rule version 3, which applies to batches sealed in record-format-3 generations only (record format 2, section 9). This file stays as the history of the decision. Original status: proposal for the owner to decide. Nothing in the engine, rule 9 or the site changes
with this file. The reference checker (`check/clearing_cases.py`) has the new rule as a second
function, `rule="second"`; the default stays today's rule. Run `python3 check/second_price_compare.py`
to reproduce every number below.

Class: B (a pricing rule; no money moves until the owner chooses and the engine is changed in a
later pull request).

## The problem in plain words

Today, when a resting order fills, the batch price goes to the aggressive end: the newcomer
pays its own limit. Four findings:

- A newcomer bids 101 against a resting sell at 100.10 and pays 101, 0.9% more than on a
  continuous book. If the newcomer bids 110, it pays 110, which is 9.9% more.
- One resting lot at 98 moves a whole batch: a seller then sells 49 more at 99 into a buyer
  at 101 and the batch clears at 101, not 100. (The "cliff" in rule 9.)
- Two accounts can pass money: A rests a sell at 100, B buys at 110, the price is 110.
- The owner's idea: the aggressor should keep the improvement over its own limit. This is the
  second-price (Vickrey) idea: you pay what the best order you beat offered, not what you bid.

## The rule, ready to replace rule 9 step 2

2. **Resting orders fill: the aggressor pays the best competing offer it beat.** Step 2
   applies exactly when today's step 2 applies: after allocating at each largest-volume
   candidate, one candidate is left with a total resting improvement above 0. Let `c` be that
   candidate. If the resting orders that fill at `c` are all on one side (the passive side),
   the other side is the aggressive side, and the price is set as follows. If they are on both
   sides, the price is `c`, as today.
    - Aggressive buys, resting sells: the price is the larger of (a) the highest limit among
      the sells that fill, and (b) the highest limit among the buys that fill less than their
      size, except a buy whose own account is the only account with a filled buy lot. If there
      is no such buy, the price is (a).
    - Aggressive sells, resting buys: the price is the smaller of (a) the lowest limit among
      the buys that fill, and (b) the lowest limit among the sells that fill less than their
      size, except a sell whose own account is the only account with a filled sell lot. If
      there is no such sell, the price is (a).
    - In words: each winner pays the best competing offer from another account. If several
      accounts win, the price is the highest such offer for buys (the lowest for sells), so
      each winner's price is at least that.
    - The price is never worse for the aggressor than `c`. Volume, eligibility, priority
      (rule 8), allocation (rule 10) and rotation (rule 11) do not change: at this price the
      same orders fill the same lots (`check/second_price_compare.py` asserts this on every
      case). One price still holds for the batch, and no order trades worse than its limit.
    - When no resting order fills, or the candidates stay tied, steps 3 to 5 decide as today.

Why the exception: an account's own part-filled order is not a competitor. If it counted, a
large taker would set its own price at its own limit (case 30 below) and the rule would give
nothing. But another account's part-filled order is a competitor, even if that account also
filled some lots. Example (case 23): a resting sell of 10 at 100.10 and three accounts that each
bid 10 at their true value 101. They share the 10 lots 4/3/3, so all three have a filled lot.
A first draft ignored every account with a filled lot, found no rival and priced the batch at
100.10, which gave the maker no protection. Now each winner faces the other two, and the batch
clears at 101.

Same 10 lots, other mixes: two at 101 and one at 100.50 clear at 101 (the two share, each is
the other's rival; case 24). One at 101 and one at 100.50 clear at 100.50 (the loser's bid;
case 25).

Gap found while writing it: "the account of the lowest-limit filled buy" is not well defined,
because several accounts can fill at the same lowest limit; so the exception is stated per
order and per account, as above. The price cannot exceed today's: an under-filled buy never
has a limit above the marginal filled buy, and the price is capped at today's anyway.

## What the table shows

Prices are in the units of each case; the trader's cases use cents-style prices, so 10010
prints as 100.10. "Gains" and "loses" compare the proposed price with today's, lot by lot.
This is the real output of `python3 check/second_price_compare.py`.

```
prices in the case's own units; rest = order from an earlier batch; (x) = account

[1] spec A less
    book:     rest s(s) sell 5@100; b(b) buy 10@105
    current:  price 105, volume 5, fills s=5 b=5
    proposed: price 100, volume 5, fills s=5 b=5
    change:   b gains 25.00, s loses 25.00
[2] spec B equal ref102
    book:     rest s(s) sell 10@100; b(b) buy 10@105
    current:  price 105, volume 10, fills s=10 b=10
    proposed: price 100, volume 10, fills s=10 b=10
    change:   b gains 50.00, s loses 50.00
[3] spec B equal ref98
    book:     rest s(s) sell 10@100; b(b) buy 10@105
    current:  price 105, volume 10, fills s=10 b=10
    proposed: price 100, volume 10, fills s=10 b=10
    change:   b gains 50.00, s loses 50.00
[4] spec B equal ref110
    book:     rest s(s) sell 10@100; b(b) buy 10@105
    current:  price 105, volume 10, fills s=10 b=10
    proposed: price 100, volume 10, fills s=10 b=10
    change:   b gains 50.00, s loses 50.00
[5] spec C more
    book:     rest s(s) sell 10@100; b(b) buy 5@105
    current:  price 105, volume 5, fills s=5 b=5
    proposed: price 100, volume 5, fills s=5 b=5
    change:   b gains 25.00, s loses 25.00
[6] spec D levels
    book:     rest s1(s1) sell 4@100; rest s2(s2) sell 4@103; rest s3(s3) sell 4@106; b(b) buy 10@105
    current:  price 105, volume 8, fills s1=4 s2=4 b=8
    proposed: price 103, volume 8, fills s1=4 s2=4 b=8
    change:   b gains 16.00, s1 loses 8.00, s2 loses 8.00
[7] spec E passive first
    book:     rest A(A) sell 5@100; B(B) sell 5@100; b(b) buy 6@105
    current:  price 105, volume 6, fills A=5 B=1 b=6
    proposed: price 100, volume 6, fills A=5 B=1 b=6
    change:   A loses 25.00, B loses 5.00, b gains 30.00
[8] spec F pro-rata
    book:     A(A) sell 6@100; B(B) sell 3@100; b(b) buy 4@105
    current:  price 100, volume 4, fills A=3 B=1 b=4
    proposed: price 100, volume 4, fills A=3 B=1 b=4
    change:   no change
[9] spec G mixed ref102
    book:     b1(b1) buy 5@102; b2(b2) buy 5@100; s1(s1) sell 5@101; s2(s2) sell 5@99
    current:  price 101, volume 5, fills b1=5 s2=5
    proposed: price 101, volume 5, fills b1=5 s2=5
    change:   no change
[10] spec G mixed ref98
    book:     b1(b1) buy 5@102; b2(b2) buy 5@100; s1(s1) sell 5@101; s2(s2) sell 5@99
    current:  price 100, volume 5, fills b1=5 s2=5
    proposed: price 100, volume 5, fills b1=5 s2=5
    change:   no change
[11] spec H batch volume over one order
    book:     rest s(s) sell 10@100; b1(b1) buy 5@105; b2(b2) buy 5@104
    current:  price 104, volume 10, fills s=10 b1=5 b2=5
    proposed: price 100, volume 10, fills s=10 b1=5 b2=5
    change:   b1 gains 20.00, b2 gains 20.00, s loses 40.00
[12] spec I resting buy, aggressive sell
    book:     rest b(b) buy 10@100; s(s) sell 5@95
    current:  price 95, volume 5, fills b=5 s=5
    proposed: price 100, volume 5, fills b=5 s=5
    change:   b loses 25.00, s gains 25.00
[13] spec J resting on both sides falls back to Xetra
    book:     rest rb(rb) buy 5@99; rest rs(rs) sell 5@101; ab(ab) buy 5@101; as(as) sell 5@99
    current:  price 100, volume 5, fills ab=5 as=5
    proposed: price 100, volume 5, fills ab=5 as=5
    change:   no change
[14] owner: sell 1@50,000 meets buys 1@50,000 and 1@50,500
    book:     rest S(S) sell 1@50000; X(X) buy 1@50000; Y(Y) buy 1@50500
    current:  price 50500, volume 1, fills S=1 Y=1
    proposed: price 50000, volume 1, fills S=1 Y=1
    change:   S loses 500.00, Y gains 500.00
[15] cliff: resting lot 1@98 plus new sell 49@99, buyer 50@101
    book:     rest Xrest(X) sell 1@98.00; Xnew(X) sell 49@99.00; V(V) buy 50@101.00
    current:  price 101.00, volume 50, fills Xrest=1 Xnew=49 V=50
    proposed: price 99.00, volume 50, fills Xrest=1 Xnew=49 V=50
    change:   V gains 100.00, X loses 100.00
[16] cliff: same batch without the resting lot
    book:     Xnew(X) sell 50@99.00; V(V) buy 50@101.00
    current:  price 100.00, volume 50, fills Xnew=50 V=50
    proposed: price 100.00, volume 50, fills Xnew=50 V=50
    change:   no change
[17] newcomer bids 101 against quote 100.10
    book:     rest M(M) sell 10@100.10; ret(ret) buy 1@101.00
    current:  price 101.00, volume 1, fills M=1 ret=1
    proposed: price 100.10, volume 1, fills M=1 ret=1
    change:   M loses 0.90, ret gains 0.90
[18] newcomer bids 110 against quote 100.10
    book:     rest M(M) sell 10@100.10; ret(ret) buy 1@110.00
    current:  price 110.00, volume 1, fills M=1 ret=1
    proposed: price 100.10, volume 1, fills M=1 ret=1
    change:   M loses 9.90, ret gains 9.90
[19] two-account transfer: A rests sell 10@100, B buys 10@110
    book:     rest A(A) sell 10@100.00; B(B) buy 10@110.00
    current:  price 110.00, volume 10, fills A=10 B=10
    proposed: price 100.00, volume 10, fills A=10 B=10
    change:   A loses 100.00, B gains 100.00
[20] transfer with a shill: A2 also bids 10@109
    book:     rest A(A) sell 10@100.00; B(B) buy 10@110.00; A2(A2) buy 10@109.00
    current:  price 110.00, volume 10, fills A=10 B=10
    proposed: price 109.00, volume 10, fills A=10 B=10
    change:   A loses 10.00, B gains 10.00
[21] lone sniper bids exactly the quote
    book:     rest M(M) sell 10@100.10; s1(s1) buy 10@100.10
    current:  price 100.10, volume 10, fills M=10 s1=10
    proposed: price 100.10, volume 10, fills M=10 s1=10
    change:   no change
[22] three snipers bid exactly the quote
    book:     rest M(M) sell 10@100.10; s1(s1) buy 10@100.10; s2(s2) buy 10@100.10; s3(s3) buy 10@100.10
    current:  price 100.10, volume 10, fills M=10 s1=4 s2=3 s3=3
    proposed: price 100.10, volume 10, fills M=10 s1=4 s2=3 s3=3
    change:   no change
[23] three snipers at their true value 101
    book:     rest M(M) sell 10@100.10; s1(s1) buy 10@101.00; s2(s2) buy 10@101.00; s3(s3) buy 10@101.00
    current:  price 101.00, volume 10, fills M=10 s1=4 s2=3 s3=3
    proposed: price 101.00, volume 10, fills M=10 s1=4 s2=3 s3=3
    change:   no change
[24] two snipers at 101 and one at 100.50
    book:     rest M(M) sell 10@100.10; s1(s1) buy 10@101.00; s2(s2) buy 10@101.00; s3(s3) buy 10@100.50
    current:  price 101.00, volume 10, fills M=10 s1=5 s2=5
    proposed: price 101.00, volume 10, fills M=10 s1=5 s2=5
    change:   no change
[25] one sniper 10@101 and one 10@100.50
    book:     rest M(M) sell 10@100.10; s1(s1) buy 10@101.00; s2(s2) buy 10@100.50
    current:  price 101.00, volume 10, fills M=10 s1=10
    proposed: price 100.50, volume 10, fills M=10 s1=10
    change:   M loses 5.00, s1 gains 5.00
[26] ladder alone: 9@110 plus 1@100.10
    book:     rest M(M) sell 10@100.10; a1(A) buy 9@110.00; a2(A) buy 1@100.10
    current:  price 100.10, volume 10, fills M=10 a1=9 a2=1
    proposed: price 100.10, volume 10, fills M=10 a1=9 a2=1
    change:   no change
[27] ladder against an honest 10@100.90
    book:     rest M(M) sell 10@100.10; a1(A) buy 9@110.00; a2(A) buy 1@100.10; b(B) buy 10@100.90
    current:  price 100.90, volume 10, fills M=10 a1=9 b=1
    proposed: price 100.90, volume 10, fills M=10 a1=9 b=1
    change:   no change
[28] maker shill, newcomer present: M sells 10@100.10, M2 bids 1@100.90, newcomer bids 10@101
    book:     rest M(M) sell 10@100.10; shill(M2) buy 1@100.90; new(new) buy 10@101.00
    current:  price 101.00, volume 10, fills M=10 new=10
    proposed: price 100.90, volume 10, fills M=10 new=10
    change:   M loses 1.00, new gains 1.00
[29] maker shill, newcomer absent
    book:     rest M(M) sell 10@100.10; shill(M2) buy 1@100.90
    current:  price 100.90, volume 1, fills M=1 shill=1
    proposed: price 100.10, volume 1, fills M=1 shill=1
    change:   M loses 0.80, M2 gains 0.80
[30] large taker: sell 5@100 rests, buy 10@105
    book:     rest M(M) sell 5@100; T(T) buy 10@105
    current:  price 105, volume 5, fills M=5 T=5
    proposed: price 100, volume 5, fills M=5 T=5
    change:   M loses 25.00, T gains 25.00
[31] large taker splits in one account: 5@105 and 5@104
    book:     rest M(M) sell 5@100; T1(T) buy 5@105; T2(T) buy 5@104
    current:  price 105, volume 5, fills M=5 T1=5
    proposed: price 100, volume 5, fills M=5 T1=5
    change:   M loses 25.00, T gains 25.00
[32] large taker splits over two accounts: 5@105 and 5@104
    book:     rest M(M) sell 5@100; T1(T) buy 5@105; T2(U) buy 5@104
    current:  price 105, volume 5, fills M=5 T1=5
    proposed: price 104, volume 5, fills M=5 T1=5
    change:   M loses 5.00, T gains 5.00
[33] mirror: resting buy 5@100, new sells 5@95 and 5@96 (two accounts)
    book:     rest M(M) buy 5@100; A(A) sell 5@95; C(C) sell 5@96
    current:  price 95, volume 5, fills M=5 A=5
    proposed: price 96, volume 5, fills M=5 A=5
    change:   A gains 5.00, M loses 5.00

random run: seed 20261231, 4000 batches of 2 to 7 orders, prices 96 to 104, sizes 1 to 6, 4 accounts
  cleared batches: 2858
  price differs: 905 (31.7% of cleared batches)
  size of the difference in ticks: smallest 1, mean 2.71, largest 8
  checks that held on every batch: same volume, same fills, no fill worse than its limit, rule 8 priority,
  result independent of input order, the price moves only towards the aggressor (buyer pays less, seller gets more)
```

## What improves

- The owner's example (case 14): the resting seller at 50,000 now sells at 50,000, not 50,500.
  The buyer at 50,500 keeps 500 of improvement instead of handing it to the seller.
- Three snipers at their true value 101 (case 23) still clear at 101: the competition between
  them sets the price, as the owner wants; the maker is protected. The newcomer (cases 17, 18): pays 100.10 for a 100.10 quote, whether it bids 101 or 110.
- The cliff (case 15): the batch clears at 99, the price of the last seller it needed, not 101.
- Pure transfer (case 19): A and B alone can no longer move 10 per lot; the price is 100.
- A single large taker (case 30): pays the quote, 100, not its own limit 105.
- Several levels (case 6): everyone pays 103, the highest quote needed, not the limit 105.
- In the random run, the proposed price is never worse than today's for the aggressor.

## What gets worse

- Resting makers earn less. Today a resting order gets the improvement up to the aggressor's
  limit. Under the proposal it gets its own price unless a rival bid sets it higher. The
  reward rule 9 step 2 was built to give (a maker not sniped on a stale quote, paid for
  sitting through a batch) shrinks to "filled at your own limit". Spreads may widen.
- A reverse cliff (case 15 against case 16): without the resting lot the batch clears at 100;
  with it the batch clears at 99. The seller who rests one lot loses 1 on each of 50 lots.
  The jump is smaller and it now hurts the maker.

## Weaknesses found

1. A maker's second account can place a losing "shill" bid (cases 28, 29). M rests a sell of
   10 at 100.10. A newcomer bids 10 at 101. Without a shill the newcomer pays 100.10. M's
   second account M2 bids 1 at 100.90 in the same batch. The shill loses to the newcomer, but
   its limit is now the best bid beaten, so the newcomer pays 100.90 and M earns 0.80 on each
   of 10 lots, 8.00 in all. The shill costs M nothing: if the newcomer is absent, M2 buys one
   lot from M at 100.10 (case 29), M's own price. Limit on the damage: the newcomer never pays
   more than today's price (101 here). So the shill can take back the gain, never more.
2. A large taker splitting its order (cases 30 to 32). Alone, a buyer of 10 at 105 against a
   quote of 5 at 100 pays 100. If it splits into 5 at 105 and 5 at 104 in one account, it
   still pays 100 (its own second order is not a competitor). If it uses two accounts, the
   second account's 5 at 104 is another account's loser and sets the price at 104. Honest
   reading: this is the same rule that makes three snipers compete, so it cannot be removed
   without also removing that. Nobody gains from the split except a maker who owns the
   second account.
3. Excluding the taker's own losing orders is right, but it only works for one account.
   The rule cannot tell two accounts of one owner from two strangers.
   Splitting across accounts is the same shill as in weakness 1. We cannot see account
   ownership, so this cannot be closed by the rule; only capped (never above today's price).
4. Passing money still works with three accounts (case 20). A rests a sell at 100, B buys 10 at
   110, A2 bids 10 at 109: the price is 109. It needs one more account than before and moves
   9 per lot, not 10.
5. A lone sniper who bids exactly the quote pays the quote (cases 21 to 25). That is fair, and
   it is the same under both rules; the proposal does not change it. Three snipers share the
   lots by rule 10 and also pay 100.10.

## Random comparison

Pinned seed, 4,000 small batches (2 to 7 orders, prices 96 to 104, 4 accounts). On every
batch the proposed rule gave the same volume and the same fills as today's, no fill worse than
its limit, rule 8 priority, and the same result for any order of input. The price differed in
905 of 2,858 cleared batches (31.7%); the difference was 1 to 8 ticks, mean 2.71, and always
towards the aggressor. The output above ends with these lines.

## Questions for the owner

1. Adopt the second price at all? Recommendation: yes, in principle. The newcomer overpay
   (0.9% to 9.9%) is the loudest complaint and the shill is capped at today's price.
2. Keep the cap "never above today's price"? Recommendation: yes, it is what makes the shill
   weakness small. It holds in the rule as written.
3. Count a resting buy that fails to fill as a rival, or only new orders? Recommendation:
   count all (simpler; a resting bid is a real competing offer).
4. Exempt only the sole winning account's own part-filled orders (so rival accounts count even
   when they also filled lots)? Recommendation: yes; it keeps true-value bidding safe (case 23).
5. Resting orders on both sides: keep today's price? Recommendation: yes; it is rare and
   no side is clearly the aggressor.
6. How to pay makers now? The proposal removes the improvement they get today.
   Recommendation: measure on the pilot first (spread and resting depth), and decide any
   maker rebate as a separate fee question, not inside the price rule.
7. Accept the shill and the reverse cliff, or add a guard? Recommendation: accept; add a guard
   only if the leaderboard shows an account pair doing it.
