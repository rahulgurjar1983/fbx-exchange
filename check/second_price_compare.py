import os
import random
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import clearing_cases as cc

R, N = 1, 2
SEED = 20261231
BATCHES = 4000


def mk(book):
    out = []
    for n, (s, q, px, b, i, *a) in enumerate(book):
        out.append(dict(side=s, qty=q, px=px, batch=b, id=i, acct=a[0] if a else i, seq=n))
    return out


def run(orders, ref, rule):
    return cc.clear(orders, ref, cc.opened_at_zero(orders), None, rule)


def money(orders, p_old, p_new, fills):
    delta = {}
    for o in orders:
        f = fills.get(o["id"], 0)
        if f and p_old != p_new:
            d = (p_old - p_new) * f if o["side"] == "B" else (p_new - p_old) * f
            delta[cc.acct(o)] = delta.get(cc.acct(o), 0) + d
    return {a: d for a, d in delta.items() if d}


def show(x, scale):
    if x is None:
        return "none"
    return f"{x / scale:.2f}" if scale != 1 else str(x)


def fills_text(fills):
    t = " ".join(f"{k}={v}" for k, v in fills.items() if v)
    return t or "-"


def book_text(orders, scale):
    parts = []
    for o in orders:
        tag = "rest " if o["batch"] < cc.CURRENT_BATCH else ""
        parts.append(f"{tag}{o['id']}({o['acct']}) {'buy' if o['side'] == 'B' else 'sell'} {o['qty']}@{show(o['px'], scale)}")
    return "; ".join(parts)


SPEC = [c for c in cc.cases if c[0][0] in "ABCDEFGHIJ" and c[0][1] == " "]

ACASES = []
for name, book, ref, *_ in SPEC:
    ACASES.append((f"spec {name}", [(s, q, px, b, i) for s, q, px, b, i in book], ref, 1))

ACASES += [
    ("owner: sell 1@50,000 meets buys 1@50,000 and 1@50,500", [("S", 1, 50000, R, "S"), ("B", 1, 50000, N, "X"), ("B", 1, 50500, N, "Y")], 50250, 1),
    ("cliff: resting lot 1@98 plus new sell 49@99, buyer 50@101", [("S", 1, 9800, R, "Xrest", "X"), ("S", 49, 9900, N, "Xnew", "X"), ("B", 50, 10100, N, "V", "V")], 10000, 100),
    ("cliff: same batch without the resting lot", [("S", 50, 9900, N, "Xnew", "X"), ("B", 50, 10100, N, "V", "V")], 10000, 100),
    ("newcomer bids 101 against quote 100.10", [("S", 10, 10010, R, "M"), ("B", 1, 10100, N, "ret")], 10000, 100),
    ("newcomer bids 110 against quote 100.10", [("S", 10, 10010, R, "M"), ("B", 1, 11000, N, "ret")], 10000, 100),
    ("two-account transfer: A rests sell 10@100, B buys 10@110", [("S", 10, 10000, R, "A"), ("B", 10, 11000, N, "B")], 10000, 100),
    ("transfer with a shill: A2 also bids 10@109", [("S", 10, 10000, R, "A"), ("B", 10, 11000, N, "B"), ("B", 10, 10900, N, "A2")], 10000, 100),
    ("lone sniper bids exactly the quote", [("S", 10, 10010, R, "M"), ("B", 10, 10010, N, "s1")], 10000, 100),
    ("three snipers bid exactly the quote", [("S", 10, 10010, R, "M"), ("B", 10, 10010, N, "s1"), ("B", 10, 10010, N, "s2"), ("B", 10, 10010, N, "s3")], 10000, 100),
    ("three snipers at their true value 101", [("S", 10, 10010, R, "M"), ("B", 10, 10100, N, "s1"), ("B", 10, 10100, N, "s2"), ("B", 10, 10100, N, "s3")], 10000, 100),
    ("two snipers at 101 and one at 100.50", [("S", 10, 10010, R, "M"), ("B", 10, 10100, N, "s1"), ("B", 10, 10100, N, "s2"), ("B", 10, 10050, N, "s3")], 10000, 100),
    ("one sniper 10@101 and one 10@100.50", [("S", 10, 10010, R, "M"), ("B", 10, 10100, N, "s1"), ("B", 10, 10050, N, "s2")], 10000, 100),
    ("ladder alone: 9@110 plus 1@100.10", [("S", 10, 10010, R, "M"), ("B", 9, 11000, N, "a1", "A"), ("B", 1, 10010, N, "a2", "A")], 10000, 100),
    ("ladder against an honest 10@100.90", [("S", 10, 10010, R, "M"), ("B", 9, 11000, N, "a1", "A"), ("B", 1, 10010, N, "a2", "A"), ("B", 10, 10090, N, "b", "B")], 10000, 100),
    ("maker shill, newcomer present: M sells 10@100.10, M2 bids 1@100.90, newcomer bids 10@101", [("S", 10, 10010, R, "M"), ("B", 1, 10090, N, "shill", "M2"), ("B", 10, 10100, N, "new")], 10000, 100),
    ("maker shill, newcomer absent", [("S", 10, 10010, R, "M"), ("B", 1, 10090, N, "shill", "M2")], 10000, 100),
    ("large taker: sell 5@100 rests, buy 10@105", [("S", 5, 100, R, "M"), ("B", 10, 105, N, "T")], 100, 1),
    ("large taker splits in one account: 5@105 and 5@104", [("S", 5, 100, R, "M"), ("B", 5, 105, N, "T1", "T"), ("B", 5, 104, N, "T2", "T")], 100, 1),
    ("large taker splits over two accounts: 5@105 and 5@104", [("S", 5, 100, R, "M"), ("B", 5, 105, N, "T1", "T"), ("B", 5, 104, N, "T2", "U")], 100, 1),
    ("mirror: resting buy 5@100, new sells 5@95 and 5@96 (two accounts)", [("B", 5, 100, R, "M"), ("S", 5, 95, N, "A"), ("S", 5, 96, N, "C")], 100, 1),
]


def table():
    print("prices in the case's own units; rest = order from an earlier batch; (x) = account")
    print()
    n = 0
    for name, book, ref, scale in ACASES:
        orders = mk(book)
        p0, v0, f0 = run(orders, ref, "current")
        p1, v1, f1 = run(orders, ref, "second")
        assert v0 == v1 and f0 == f1, (name, f0, f1)
        cc.check_invariants(orders, p1, v1, f1) if p1 is not None else None
        d = money(orders, p0, p1, f1)
        gl = ", ".join(f"{a} {'gains' if x > 0 else 'loses'} {abs(x) / scale:.2f}" for a, x in sorted(d.items())) or "no change"
        n += 1
        print(f"[{n}] {name}")
        print(f"    book:     {book_text(orders, scale)}")
        print(f"    current:  price {show(p0, scale)}, volume {v0}, fills {fills_text(f0)}")
        print(f"    proposed: price {show(p1, scale)}, volume {v1}, fills {fills_text(f1)}")
        print(f"    change:   {gl}")
    print()


def random_batch(rng):
    accts = ["a", "b", "c", "d"]
    orders = []
    for n in range(rng.randint(2, 7)):
        orders.append(dict(side=rng.choice("BS"), qty=rng.randint(1, 6), px=rng.randint(96, 104), batch=rng.choice((R, N, N)), id=f"o{n}", acct=rng.choice(accts), seq=n))
    return orders


def randomised():
    rng = random.Random(SEED)
    cleared = differ = step2 = 0
    shifts = []
    for _ in range(BATCHES):
        orders = random_batch(rng)
        ref = rng.randint(96, 104)
        p0, v0, f0 = run(orders, ref, "current")
        p1, v1, f1 = run(orders, ref, "second")
        assert v0 == v1, (orders, v0, v1)
        assert (p0 is None) == (p1 is None)
        assert f0 == f1, (orders, f0, f1)
        if p1 is None:
            continue
        cleared += 1
        for o in orders:
            if f1[o["id"]]:
                assert cc.eligible(o, p1), (orders, p1, o)
        cc.check_invariants(orders, p1, v1, f1)
        for perm in (orders[::-1],):
            assert run(list(perm), ref, "second")[:3] == (p1, v1, f1)
        if p0 != p1:
            differ += 1
            buys_aggressive = any(o["side"] == "S" and o["batch"] < N and f1[o["id"]] for o in orders)
            assert (p1 < p0) if buys_aggressive else (p1 > p0), (orders, p0, p1)
            shifts.append(abs(p0 - p1))
    print(f"random run: seed {SEED}, {BATCHES} batches of 2 to 7 orders, prices 96 to 104, sizes 1 to 6, 4 accounts")
    print(f"  cleared batches: {cleared}")
    print(f"  price differs: {differ} ({100 * differ / cleared:.1f}% of cleared batches)")
    if shifts:
        print(f"  size of the difference in ticks: smallest {min(shifts)}, mean {sum(shifts) / len(shifts):.2f}, largest {max(shifts)}")
    print("  checks that held on every batch: same volume, same fills, no fill worse than its limit, rule 8 priority,")
    print("  result independent of input order, the price moves only towards the aggressor (buyer pays less, seller gets more)")


if __name__ == "__main__":
    table()
    randomised()
