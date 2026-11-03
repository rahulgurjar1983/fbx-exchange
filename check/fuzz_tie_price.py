import random
import sys

import clearing_cases as cc

random.seed(17)
checked = changed = 0
for _ in range(20000):
    n = random.randint(2, 8)
    orders = [
        dict(side=random.choice("BS"), qty=random.randint(1, 6), px=random.randint(98, 102), batch=random.choice([1, 2]), id=f"o{i}", acct=f"a{random.randint(0, 3)}")
        for i in range(n)
    ]
    p, _, _ = cc.clear(orders, 100, {f"a{k}": 0 for k in range(4)})
    for _ in range(6):
        last_won = {f"a{k}": random.randint(0, 9) for k in range(4)}
        checked += 1
        if cc.clear(orders, 100, last_won)[0] != p:
            changed += 1
print(f"tie rotation states tried: {checked}; price changed by the tie-break: {changed}")
sys.exit(1 if changed or not checked else 0)
