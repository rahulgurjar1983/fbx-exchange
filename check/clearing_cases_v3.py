import itertools
import sys

import clearing_cases as cc

CASES = [
    ('spec A less', [('S', 5, 100, 1, 's', 's'), ('B', 10, 105, 2, 'b', 'b')], 102, 105, 100, 5, {'s': 5, 'b': 5}),
    ('spec B equal ref102', [('S', 10, 100, 1, 's', 's'), ('B', 10, 105, 2, 'b', 'b')], 102, 105, 100, 10, {'s': 10, 'b': 10}),
    ('spec B equal ref98', [('S', 10, 100, 1, 's', 's'), ('B', 10, 105, 2, 'b', 'b')], 98, 105, 100, 10, {'s': 10, 'b': 10}),
    ('spec B equal ref110', [('S', 10, 100, 1, 's', 's'), ('B', 10, 105, 2, 'b', 'b')], 110, 105, 100, 10, {'s': 10, 'b': 10}),
    ('spec C more', [('S', 10, 100, 1, 's', 's'), ('B', 5, 105, 2, 'b', 'b')], 102, 105, 100, 5, {'s': 5, 'b': 5}),
    ('spec D levels', [('S', 4, 100, 1, 's1', 's1'), ('S', 4, 103, 1, 's2', 's2'), ('S', 4, 106, 1, 's3', 's3'), ('B', 10, 105, 2, 'b', 'b')], 102, 105, 103, 8, {'s1': 4, 's2': 4, 'b': 8}),
    ('spec E passive first', [('S', 5, 100, 1, 'A', 'A'), ('S', 5, 100, 2, 'B', 'B'), ('B', 6, 105, 2, 'b', 'b')], 102, 105, 100, 6, {'A': 5, 'B': 1, 'b': 6}),
    ('spec F pro-rata', [('S', 6, 100, 2, 'A', 'A'), ('S', 3, 100, 2, 'B', 'B'), ('B', 4, 105, 2, 'b', 'b')], 102, 100, 100, 4, {'A': 3, 'B': 1, 'b': 4}),
    ('spec G mixed ref102', [('B', 5, 102, 2, 'b1', 'b1'), ('B', 5, 100, 2, 'b2', 'b2'), ('S', 5, 101, 2, 's1', 's1'), ('S', 5, 99, 2, 's2', 's2')], 102, 101, 101, 5, {'b1': 5, 's2': 5}),
    ('spec G mixed ref98', [('B', 5, 102, 2, 'b1', 'b1'), ('B', 5, 100, 2, 'b2', 'b2'), ('S', 5, 101, 2, 's1', 's1'), ('S', 5, 99, 2, 's2', 's2')], 98, 100, 100, 5, {'b1': 5, 's2': 5}),
    ('spec H batch volume over one order', [('S', 10, 100, 1, 's', 's'), ('B', 5, 105, 2, 'b1', 'b1'), ('B', 5, 104, 2, 'b2', 'b2')], 102, 104, 100, 10, {'s': 10, 'b1': 5, 'b2': 5}),
    ('spec I resting buy, aggressive sell', [('B', 10, 100, 1, 'b', 'b'), ('S', 5, 95, 2, 's', 's')], 102, 95, 100, 5, {'b': 5, 's': 5}),
    ('spec J resting on both sides falls back to Xetra', [('B', 5, 99, 1, 'rb', 'rb'), ('S', 5, 101, 1, 'rs', 'rs'), ('B', 5, 101, 2, 'ab', 'ab'), ('S', 5, 99, 2, 'as', 'as')], 100, 100, 100, 5, {'ab': 5, 'as': 5}),
    ('owner: sell 1@50,000 meets buys 1@50,000 and 1@50,500', [('S', 1, 50000, 1, 'S', 'S'), ('B', 1, 50000, 2, 'X', 'X'), ('B', 1, 50500, 2, 'Y', 'Y')], 50250, 50500, 50000, 1, {'S': 1, 'Y': 1}),
    ('cliff: resting lot 1@98 plus new sell 49@99, buyer 50@101', [('S', 1, 9800, 1, 'Xrest', 'X'), ('S', 49, 9900, 2, 'Xnew', 'X'), ('B', 50, 10100, 2, 'V', 'V')], 10000, 10100, 9900, 50, {'Xrest': 1, 'Xnew': 49, 'V': 50}),
    ('cliff: same batch without the resting lot', [('S', 50, 9900, 2, 'Xnew', 'X'), ('B', 50, 10100, 2, 'V', 'V')], 10000, 10000, 10000, 50, {'Xnew': 50, 'V': 50}),
    ('newcomer bids 101 against quote 100.10', [('S', 10, 10010, 1, 'M', 'M'), ('B', 1, 10100, 2, 'ret', 'ret')], 10000, 10100, 10010, 1, {'M': 1, 'ret': 1}),
    ('newcomer bids 110 against quote 100.10', [('S', 10, 10010, 1, 'M', 'M'), ('B', 1, 11000, 2, 'ret', 'ret')], 10000, 11000, 10010, 1, {'M': 1, 'ret': 1}),
    ('two-account transfer: A rests sell 10@100, B buys 10@110', [('S', 10, 10000, 1, 'A', 'A'), ('B', 10, 11000, 2, 'B', 'B')], 10000, 11000, 10000, 10, {'A': 10, 'B': 10}),
    ('transfer with a shill: A2 also bids 10@109', [('S', 10, 10000, 1, 'A', 'A'), ('B', 10, 11000, 2, 'B', 'B'), ('B', 10, 10900, 2, 'A2', 'A2')], 10000, 11000, 10900, 10, {'A': 10, 'B': 10}),
    ('lone sniper bids exactly the quote', [('S', 10, 10010, 1, 'M', 'M'), ('B', 10, 10010, 2, 's1', 's1')], 10000, 10010, 10010, 10, {'M': 10, 's1': 10}),
    ('three snipers bid exactly the quote', [('S', 10, 10010, 1, 'M', 'M'), ('B', 10, 10010, 2, 's1', 's1'), ('B', 10, 10010, 2, 's2', 's2'), ('B', 10, 10010, 2, 's3', 's3')], 10000, 10010, 10010, 10, {'M': 10, 's1': 4, 's2': 3, 's3': 3}),
    ('three snipers at their true value 101', [('S', 10, 10010, 1, 'M', 'M'), ('B', 10, 10100, 2, 's1', 's1'), ('B', 10, 10100, 2, 's2', 's2'), ('B', 10, 10100, 2, 's3', 's3')], 10000, 10100, 10100, 10, {'M': 10, 's1': 4, 's2': 3, 's3': 3}),
    ('two snipers at 101 and one at 100.50', [('S', 10, 10010, 1, 'M', 'M'), ('B', 10, 10100, 2, 's1', 's1'), ('B', 10, 10100, 2, 's2', 's2'), ('B', 10, 10050, 2, 's3', 's3')], 10000, 10100, 10100, 10, {'M': 10, 's1': 5, 's2': 5}),
    ('one sniper 10@101 and one 10@100.50', [('S', 10, 10010, 1, 'M', 'M'), ('B', 10, 10100, 2, 's1', 's1'), ('B', 10, 10050, 2, 's2', 's2')], 10000, 10100, 10050, 10, {'M': 10, 's1': 10}),
    ('ladder alone: 9@110 plus 1@100.10', [('S', 10, 10010, 1, 'M', 'M'), ('B', 9, 11000, 2, 'a1', 'A'), ('B', 1, 10010, 2, 'a2', 'A')], 10000, 10010, 10010, 10, {'M': 10, 'a1': 9, 'a2': 1}),
    ('ladder against an honest 10@100.90', [('S', 10, 10010, 1, 'M', 'M'), ('B', 9, 11000, 2, 'a1', 'A'), ('B', 1, 10010, 2, 'a2', 'A'), ('B', 10, 10090, 2, 'b', 'B')], 10000, 10090, 10090, 10, {'M': 10, 'a1': 9, 'b': 1}),
    ('maker shill, newcomer present: M sells 10@100.10, M2 bids 1@100.90, newcomer bids 10@101', [('S', 10, 10010, 1, 'M', 'M'), ('B', 1, 10090, 2, 'shill', 'M2'), ('B', 10, 10100, 2, 'new', 'new')], 10000, 10100, 10090, 10, {'M': 10, 'new': 10}),
    ('maker shill, newcomer absent', [('S', 10, 10010, 1, 'M', 'M'), ('B', 1, 10090, 2, 'shill', 'M2')], 10000, 10090, 10010, 1, {'M': 1, 'shill': 1}),
    ('large taker: sell 5@100 rests, buy 10@105', [('S', 5, 100, 1, 'M', 'M'), ('B', 10, 105, 2, 'T', 'T')], 100, 105, 100, 5, {'M': 5, 'T': 5}),
    ('large taker splits in one account: 5@105 and 5@104', [('S', 5, 100, 1, 'M', 'M'), ('B', 5, 105, 2, 'T1', 'T'), ('B', 5, 104, 2, 'T2', 'T')], 100, 105, 100, 5, {'M': 5, 'T1': 5}),
    ('large taker splits over two accounts: 5@105 and 5@104', [('S', 5, 100, 1, 'M', 'M'), ('B', 5, 105, 2, 'T1', 'T'), ('B', 5, 104, 2, 'T2', 'U')], 100, 105, 104, 5, {'M': 5, 'T1': 5}),
    ('mirror: resting buy 5@100, new sells 5@95 and 5@96 (two accounts)', [('B', 5, 100, 1, 'M', 'M'), ('S', 5, 95, 2, 'A', 'A'), ('S', 5, 96, 2, 'C', 'C')], 100, 95, 96, 5, {'M': 5, 'A': 5}),
]


def orders_of(book):
    return [dict(side=s, qty=q, px=px, batch=b, id=i, acct=a, seq=n) for n, (s, q, px, b, i, a) in enumerate(book)]


def judge(name, book, ref, version, want_p, want_v, want_fills):
    orders = orders_of(book)
    p, v, fills = cc.clear(orders, ref, cc.opened_at_zero(orders), None, version=version)
    errs = []
    if (p, v) != (want_p, want_v):
        errs.append(f"price/volume {(p, v)} != {(want_p, want_v)}")
    full = {o["id"]: 0 for o in orders} | want_fills
    if fills != full:
        errs.append(f"fills {fills} != {full}")
    cc.check_invariants(orders, p, v, fills)
    for perm in itertools.islice(itertools.permutations(orders), 720):
        if cc.clear(list(perm), ref, cc.opened_at_zero(orders), None, version=version) != (p, v, fills):
            errs.append("result depends on input order")
            break
    print(("PASS " if not errs else "FAIL ") + f"rule version {version}: {name}: p*={p} V={v}" + (" " + " ".join(errs) if errs else ""))
    return not errs


def main():
    ok = True
    for name, book, ref, old, new, volume, fills in CASES:
        ok &= judge(name, book, ref, 2, old, volume, fills)
        ok &= judge(name, book, ref, 3, new, volume, fills)
        ok &= judge(name, book, ref, 1, old, volume, fills)
    return ok


if __name__ == "__main__":
    sys.exit(0 if main() else 1)
