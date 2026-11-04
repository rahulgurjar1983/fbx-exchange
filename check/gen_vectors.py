import json
import random
import sys
from pathlib import Path

import clearing_cases as cc

OUT = Path(__file__).with_name("vectors.json")


def book(rng):
    n = rng.randint(2, 8)
    return [
        dict(side=rng.choice("BS"), qty=rng.randint(1, 6), px=rng.randint(97, 103), batch=rng.choice([1, 2]), id=i, acct=rng.randint(0, 3), seq=i)
        for i in range(n)
    ]


def tie_book(rng):
    n = rng.randint(2, 6)
    sells = [dict(side="S", qty=rng.randint(1, 3), px=100, batch=2, id=i, acct=rng.randint(0, 3), seq=i) for i in range(n)]
    total = sum(o["qty"] for o in sells)
    return sells + [dict(side="B", qty=rng.randint(1, total), px=100, batch=2, id=n, acct=4, seq=n)]


def row(o):
    return [o["side"], o["qty"], o["px"], o["batch"], o["id"], o["acct"], o["seq"]]


def vectors():
    rng = random.Random(23)
    out = []
    for k in range(2500):
        orders = tie_book(rng) if k % 5 == 0 else book(rng)
        rotation = {a: rng.randint(0, 9) for a in range(5)}
        ref = rng.randint(97, 103)
        won = set()
        p, v, fills = cc.clear(orders, ref, rotation, won)
        out.append(dict(
            orders=[row(o) for o in orders],
            reference=ref,
            rotation=rotation,
            price=p,
            volume=v,
            fills={str(k): n for k, n in fills.items() if n},
            winners=sorted(won),
        ))
    return out


def render():
    return json.dumps(vectors(), separators=(",", ":"), sort_keys=True) + "\n"


if __name__ == "__main__":
    text = render()
    if sys.argv[1:] == ["--check"]:
        same = OUT.read_text() == text
        print("vectors.json matches clearing_cases.py" if same else "vectors.json is stale: run python3 check/gen_vectors.py")
        sys.exit(0 if same else 1)
    OUT.write_text(text)
    print(f"wrote {len(json.loads(text))} vectors to {OUT}")
