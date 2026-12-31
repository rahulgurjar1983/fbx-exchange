import itertools
import sys
from fractions import Fraction


CURRENT_BATCH = 2


def price(orders, ref, last_won=None, rule="current", version=None):
    if version is not None:
        rule = "second" if version == 3 else "current"
    cands = sorted({o["px"] for o in orders})
    rows = []
    for p in cands:
        d = sum(o["qty"] for o in orders if o["side"] == "B" and o["px"] >= p)
        s = sum(o["qty"] for o in orders if o["side"] == "S" and o["px"] <= p)
        rows.append((p, min(d, s), d - s))
    vmax = max(r[1] for r in rows)
    if vmax == 0:
        return None, 0
    rows = [r for r in rows if r[1] == vmax]
    gain = {r[0]: resting_improvement(orders, r[0], vmax, last_won) for r in rows}
    best = max(gain.values())
    if best > 0:
        rows = [r for r in rows if gain[r[0]] == best]
        if len(rows) == 1:
            if rule == "second":
                return second_price(orders, rows[0][0], vmax, last_won), vmax
            return rows[0][0], vmax
    m = min(abs(r[2]) for r in rows)
    rows = [r for r in rows if abs(r[2]) == m]
    if all(r[2] > 0 for r in rows):
        return max(r[0] for r in rows), vmax
    if all(r[2] < 0 for r in rows):
        return min(r[0] for r in rows), vmax
    if any(r[2] > 0 for r in rows) and any(r[2] < 0 for r in rows):
        lo = max(r[0] for r in rows if r[2] > 0)
        hi = min(r[0] for r in rows if r[2] < 0)
    else:
        lo, hi = min(r[0] for r in rows), max(r[0] for r in rows)
    assert lo <= hi
    return min(max(ref, lo), hi), vmax


def second_price(orders, p, v, last_won=None):
    fills = {}
    fills.update(allocate(orders, "B", p, v, last_won))
    fills.update(allocate(orders, "S", p, v, last_won))
    resting_sides = {o["side"] for o in orders if o["batch"] < CURRENT_BATCH and fills.get(o["id"], 0)}
    if len(resting_sides) != 1:
        return p
    passive = resting_sides.pop()
    aggressive = "B" if passive == "S" else "S"
    filled_pass = [o["px"] for o in orders if o["side"] == passive and fills.get(o["id"], 0)]
    quote = max(filled_pass) if passive == "S" else min(filled_pass)
    winners = {acct(o) for o in orders if o["side"] == aggressive and fills.get(o["id"], 0)}
    rivals = [o["px"] for o in orders if o["side"] == aggressive and fills.get(o["id"], 0) < o["qty"] and winners - {acct(o)}]
    if aggressive == "B":
        q = min(max([quote] + rivals), p)
    else:
        q = max(min([quote] + rivals), p)
    if q == p:
        return p
    again = {}
    again.update(allocate(orders, "B", q, v, last_won))
    again.update(allocate(orders, "S", q, v, last_won))
    if {k: x for k, x in again.items() if x} != {k: x for k, x in fills.items() if x}:
        return p
    return q


def resting_improvement(orders, p, v, last_won=None):
    fills = {}
    fills.update(allocate(orders, "B", p, v, last_won))
    fills.update(allocate(orders, "S", p, v, last_won))
    total = 0
    for o in orders:
        if o["batch"] < CURRENT_BATCH and fills.get(o["id"], 0):
            per_lot = p - o["px"] if o["side"] == "S" else o["px"] - p
            total += per_lot * fills[o["id"]]
    return total


def eligible(o, p):
    return o["px"] >= p if o["side"] == "B" else o["px"] <= p


def acct(o):
    return o.get("acct", o["id"])


def allocate(orders, side, p, v, last_won=None, won=None):
    last_won = last_won or {}
    elig = [o for o in orders if o["side"] == side and eligible(o, p)]
    rank = (lambda o: (-o["px"], o["batch"])) if side == "B" else (lambda o: (o["px"], o["batch"]))
    groups = {}
    for o in elig:
        groups.setdefault(rank(o), []).append(o)
    out, left = {}, v
    for k in sorted(groups):
        g = groups[k]
        tot = sum(o["qty"] for o in g)
        if tot <= left:
            for o in g:
                out[o["id"]] = o["qty"]
            left -= tot
            continue
        by_acct = {}
        for o in g:
            by_acct.setdefault(acct(o), []).append(o)
        size = {a: sum(o["qty"] for o in os) for a, os in by_acct.items()}
        shares = {a: Fraction(left * size[a], tot) for a in by_acct}
        lots = {a: int(f) for a, f in shares.items()}
        spare = left - sum(lots.values())
        rem = {a: shares[a] - int(shares[a]) for a in by_acct}
        got = sorted(by_acct, key=lambda a: (-rem[a], last_won[a], a))[:spare]
        for a in got:
            lots[a] += 1
            if won is not None and any(rem[b] == rem[a] for b in by_acct if b not in got):
                won.add(a)
        for a, os in by_acct.items():
            n = lots[a]
            for o in sorted(os, key=lambda o: o.get("seq", 0)):
                out[o["id"]] = min(n, o["qty"])
                n -= out[o["id"]]
        left = 0
        break
    return out


def clear(orders, ref, last_won=None, won=None, rule="current", version=None):
    p, v = price(orders, ref, last_won, rule, version)
    fills = {o["id"]: 0 for o in orders}
    if p is not None:
        fills.update(allocate(orders, "B", p, v, last_won, won))
        fills.update(allocate(orders, "S", p, v, last_won, won))
    return p, v, fills


def clear_and_rotate(orders, ref, rotation, batch, rule="current"):
    won = set()
    p, v, fills = clear(orders, ref, rotation, won, rule)
    return p, v, fills, rotation | {a: batch for a in won}


def check_invariants(orders, p, v, fills):
    bought = sum(fills[o["id"]] for o in orders if o["side"] == "B")
    sold = sum(fills[o["id"]] for o in orders if o["side"] == "S")
    assert bought == sold == v, (bought, sold, v)
    for o in orders:
        f = fills[o["id"]]
        assert 0 <= f <= o["qty"]
        if f:
            assert eligible(o, p), (o, p)
    for side in "BS":
        same = [o for o in orders if o["side"] == side]
        for a, b in itertools.permutations(same, 2):
            better = (a["px"] > b["px"] if side == "B" else a["px"] < b["px"]) or (
                a["px"] == b["px"] and a["batch"] < b["batch"]
            )
            if better and fills[b["id"]] > 0:
                assert fills[a["id"]] == a["qty"], (a, b)


def opened_at_zero(orders):
    return {acct(o): 0 for o in orders}


def run(name, book, ref, want_p, want_v, want_fills):
    orders = [dict(side=s, qty=q, px=px, batch=b, id=i) for s, q, px, b, i in book]
    p, v, fills = clear(orders, ref, opened_at_zero(orders))
    errs = []
    if (p, v) != (want_p, want_v):
        errs.append(f"price/volume {(p, v)} != {(want_p, want_v)}")
    full = {o["id"]: 0 for o in orders} | want_fills
    if fills != full:
        errs.append(f"fills {fills} != {full}")
    try:
        check_invariants(orders, p, v, fills)
    except AssertionError as e:
        errs.append(f"invariant {e}")
    for perm in itertools.permutations(orders):
        if clear(list(perm), ref, opened_at_zero(orders)) != (p, v, fills):
            errs.append("result depends on input order")
            break
    print(("PASS " if not errs else "FAIL ") + f"{name}: p*={p} V={v} fills={fills} {' '.join(errs)}")
    return not errs


AB = [("S", 10, 100, 1, "s"), ("B", 10, 105, 2, "b")]
G = [("B", 5, 102, 2, "b1"), ("B", 5, 100, 2, "b2"), ("S", 5, 101, 2, "s1"), ("S", 5, 99, 2, "s2")]
cases = [
    ("A less", [("S", 5, 100, 1, "s"), ("B", 10, 105, 2, "b")], 102, 105, 5, {"s": 5, "b": 5}),
    ("B equal ref102", AB, 102, 105, 10, {"s": 10, "b": 10}),
    ("B equal ref98", AB, 98, 105, 10, {"s": 10, "b": 10}),
    ("B equal ref110", AB, 110, 105, 10, {"s": 10, "b": 10}),
    ("C more", [("S", 10, 100, 1, "s"), ("B", 5, 105, 2, "b")], 102, 105, 5, {"s": 5, "b": 5}),
    ("D levels", [("S", 4, 100, 1, "s1"), ("S", 4, 103, 1, "s2"), ("S", 4, 106, 1, "s3"), ("B", 10, 105, 2, "b")], 102, 105, 8, {"s1": 4, "s2": 4, "b": 8}),
    ("E passive first", [("S", 5, 100, 1, "A"), ("S", 5, 100, 2, "B"), ("B", 6, 105, 2, "b")], 102, 105, 6, {"A": 5, "B": 1, "b": 6}),
    ("F pro-rata", [("S", 6, 100, 2, "A"), ("S", 3, 100, 2, "B"), ("B", 4, 105, 2, "b")], 102, 100, 4, {"A": 3, "B": 1, "b": 4}),
    ("G mixed ref102", G, 102, 101, 5, {"b1": 5, "s2": 5}),
    ("G mixed ref98", G, 98, 100, 5, {"b1": 5, "s2": 5}),
    ("H batch volume over one order", [("S", 10, 100, 1, "s"), ("B", 5, 105, 2, "b1"), ("B", 5, 104, 2, "b2")], 102, 104, 10, {"s": 10, "b1": 5, "b2": 5}),
    ("I resting buy, aggressive sell", [("B", 10, 100, 1, "b"), ("S", 5, 95, 2, "s")], 102, 95, 5, {"b": 5, "s": 5}),
    ("J resting on both sides falls back to Xetra", [("B", 5, 99, 1, "rb"), ("S", 5, 101, 1, "rs"), ("B", 5, 101, 2, "ab"), ("S", 5, 99, 2, "as")], 100, 100, 5, {"ab": 5, "as": 5}),
    ("K unfilled resting order cannot flip the price", [("S", 5, 101, 1, "rs"), ("B", 1, 99, 1, "rb"), ("B", 5, 101, 2, "ab"), ("S", 5, 99, 2, "as")], 100, 99, 5, {"ab": 5, "as": 5}),
    ("K without the one-lot order", [("S", 5, 101, 1, "rs"), ("B", 5, 101, 2, "ab"), ("S", 5, 99, 2, "as")], 100, 99, 5, {"ab": 5, "as": 5}),
    ("limit protection", [("B", 1, 105, 2, "b"), ("S", 1, 100, 1, "s1"), ("S", 1, 110, 1, "s2")], 102, 105, 1, {"b": 1, "s1": 1}),
    ("FAQ example, one price for everyone", [("B", 6, 101, 2, "A"), ("B", 4, 100, 2, "B"), ("S", 10, 99, 2, "C")], 100, 100, 10, {"A": 6, "B": 4, "C": 10}),
    ("FAQ example, a resting sell meets two buyers", [("S", 1, 50000, 1, "S"), ("B", 1, 50000, 2, "X"), ("B", 1, 50500, 2, "Y")], 50250, 50500, 1, {"S": 1, "Y": 1}),
    ("Xetra 7 no cross", [("S", 80, 201, 2, "s1"), ("B", 80, 200, 2, "b1"), ("B", 80, 199, 2, "b2")], 200, None, 0, {}),
    ("Xetra 1", [("B", 200, 202, 2, "b1"), ("B", 200, 201, 2, "b2"), ("B", 300, 200, 2, "b3"), ("S", 100, 200, 2, "s1"), ("S", 200, 198, 2, "s2"), ("S", 400, 197, 2, "s3")], 200, 200, 700, {"b1": 200, "b2": 200, "b3": 300, "s1": 100, "s2": 200, "s3": 400}),
    ("Xetra 2a", [("B", 400, 202, 2, "b1"), ("B", 200, 201, 2, "b2"), ("S", 300, 199, 2, "s1"), ("S", 200, 198, 2, "s2")], 200, 201, 500, {"b1": 400, "b2": 100, "s1": 300, "s2": 200}),
    ("Xetra 3a", [("B", 300, 202, 2, "b1"), ("B", 200, 201, 2, "b2"), ("S", 400, 199, 2, "s1"), ("S", 200, 198, 2, "s2")], 200, 199, 500, {"b1": 300, "b2": 200, "s1": 300, "s2": 200}),
]


def sells(spec, buy_qty):
    book = [dict(side="S", qty=q, px=100, batch=2, id=i, acct=a, seq=n) for n, (i, a, q) in enumerate(spec)]
    return book + [dict(side="B", qty=buy_qty, px=100, batch=2, id="buy", acct="X", seq=len(spec))]


def tie_case():
    checks = []
    whole = clear(sells([("A1", "A", 2), ("B1", "B", 5)], 5), 100, {"A": 0, "B": 0, "X": 0})[2]
    split = clear(sells([("A1", "A", 1), ("A2", "A", 1), ("B1", "B", 5)], 5), 100, {"A": 0, "B": 0, "X": 0})[2]
    checks.append(("splitting A's 2 lots into two orders wins A nothing", whole["A1"] == 1 and split["A1"] + split["A2"] == 1 and whole["B1"] == split["B1"] == 4))
    _, _, fills, rot = clear_and_rotate(sells([("A1", "A", 1), ("B1", "B", 1), ("C1", "C", 1)], 2), 100, {"A": 0, "B": 0, "C": 0, "X": 0}, 7)
    checks.append(("three tied accounts, two lots: the two first in rotation win and record batch 7", (fills["A1"], fills["B1"], fills["C1"]) == (1, 1, 0) and rot == {"A": 7, "B": 7, "C": 0, "X": 0}))
    rot = {"A": 0, "B": 1, "X": 0}
    seen = []
    for batch in (7, 8, 9):
        _, _, fills, rot = clear_and_rotate(sells([("A1", "A", 1), ("B1", "B", 1)], 1), 100, rot, batch)
        seen.append(next(o for o in ("A1", "B1") if fills[o]))
    checks.append(("one tied lot rotates A, B, A over three batches", seen == ["A1", "B1", "A1"]))
    _, _, _, rot = clear_and_rotate(sells([("A1", "A", 1), ("B1", "B", 4)], 2), 100, {"A": 0, "B": 0, "X": 0}, 7)
    checks.append(("a left-over lot won on a larger remainder, not a tie, changes no number", rot == {"A": 0, "B": 0, "X": 0}))
    first = clear(sells([("A1", "A", 1), ("A2", "A", 1), ("B1", "B", 2)], 2), 100, {"A": 0, "B": 0, "X": 0})[2]
    swapped = clear(sells([("A2", "A", 1), ("A1", "A", 1), ("B1", "B", 2)], 2), 100, {"A": 0, "B": 0, "X": 0})[2]
    checks.append(("reversing one account's two orders changes only which of them fills", first["A1"] + first["A2"] == swapped["A1"] + swapped["A2"] == 1 and first["B1"] == swapped["B1"] == 1 and first["A1"] == 1 and swapped["A2"] == 1))
    nocross = [dict(side="S", qty=1, px=101, batch=2, id="s", acct="A", seq=1), dict(side="B", qty=1, px=100, batch=2, id="b", acct="B", seq=2)]
    checks.append(("a no-trade changes no number", clear_and_rotate(nocross, 100, {"A": 3, "B": 5}, 9)[3] == {"A": 3, "B": 5}))
    state = {"A": 0, "B": 1, "X": 0}
    price(sells([("A1", "A", 1), ("B1", "B", 1)], 1), 100, state)
    checks.append(("working out the price leaves the state untouched", state == {"A": 0, "B": 1, "X": 0}))
    try:
        clear(sells([("A1", "A", 1), ("B1", "B", 1)], 1), 100, {"A": 0, "X": 0})
        checks.append(("a tied account with no rotation number is an error", False))
    except KeyError:
        checks.append(("a tied account with no rotation number is an error", True))
    ok = True
    for name, passed in checks:
        print(("PASS" if passed else "FAIL") + f" rotation: {name}")
        ok &= passed
    return ok


def carry_case():
    global CURRENT_BATCH
    CURRENT_BATCH = 1
    first = [dict(side="B", qty=10, px=105, batch=1, id="early"), dict(side="S", qty=4, px=100, batch=1, id="s1")]
    _, _, fills1 = clear(first, 102, opened_at_zero(first))
    CURRENT_BATCH = 2
    second = [dict(side="B", qty=10 - fills1["early"], px=105, batch=1, id="early"), dict(side="B", qty=6, px=105, batch=2, id="late"), dict(side="S", qty=6, px=100, batch=2, id="s2")]
    p, v, fills2 = clear(second, 102, opened_at_zero(second))
    passed = fills1["early"] == 4 and (p, v) == (100, 6) and fills2["early"] == 6 and fills2["late"] == 0
    print(("PASS" if passed else "FAIL") + f" carry-over: a partly filled order rests and fills before a newer order at the same price: batch 1 {fills1}, batch 2 p*={p} V={v} {fills2}")
    return passed


if __name__ == "__main__":
    ok = all([run(*c) for c in cases]) & tie_case() & carry_case()
    sys.exit(0 if ok else 1)
