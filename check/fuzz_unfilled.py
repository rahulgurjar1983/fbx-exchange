import random
import sys

import clearing_cases as cc


def decided_by_resting_gain(orders):
    cands = sorted({o["px"] for o in orders})
    rows = []
    for p in cands:
        d = sum(o["qty"] for o in orders if o["side"] == "B" and o["px"] >= p)
        s = sum(o["qty"] for o in orders if o["side"] == "S" and o["px"] <= p)
        rows.append((p, min(d, s)))
    vmax = max(r[1] for r in rows)
    if vmax == 0:
        return False
    return max(cc.resting_improvement(orders, p, vmax, cc.opened_at_zero(orders)) for p, v in rows if v == vmax) > 0


random.seed(11)
checked = moved = 0
for _ in range(40000):
    n = random.randint(2, 7)
    orders = [
        dict(side=random.choice("BS"), qty=random.randint(1, 6), px=random.randint(97, 103), batch=random.choice([1, 2]), id=f"o{i}")
        for i in range(n)
    ]
    rb = [o["px"] for o in orders if o["batch"] == 1 and o["side"] == "B"]
    rs = [o["px"] for o in orders if o["batch"] == 1 and o["side"] == "S"]
    if rb and rs and max(rb) >= min(rs):
        continue
    p, _, fills = cc.clear(orders, 100, cc.opened_at_zero(orders))
    for o in orders:
        if o["batch"] == 1 and fills[o["id"]] == 0:
            rest = [x for x in orders if x is not o]
            p2, _, _ = cc.clear(rest, 100, cc.opened_at_zero(rest))
            checked += 1
            if p2 != p and (decided_by_resting_gain(orders) or decided_by_resting_gain(rest)):
                moved += 1
print(f"unfilled resting orders checked: {checked}; moved the price through step 2: {moved}")
sys.exit(1 if moved else 0)
