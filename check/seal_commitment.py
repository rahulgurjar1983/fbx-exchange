import copy
import hashlib
import json
import re
import sys
from pathlib import Path

VECTORS = Path(__file__).resolve().parent.parent / "crates" / "fbx-journal" / "tests" / "seal_commitment.json"
TAG = b"fbx-seal-v3"
BOOK_BYTES = 40
SIDES = {"buy": b"\x00", "sell": b"\x01"}


def position(p):
    generation = bytes.fromhex(p["generation"])
    assert len(generation) == 16, p
    return generation + p["seq"].to_bytes(8, "big")


class Refused(Exception):
    pass


def book(b):
    if not isinstance(b, str) or not 1 <= len(b) <= BOOK_BYTES or not re.fullmatch(r"[A-Z0-9]+(-[A-Z0-9]+)*", b):
        raise Refused(f"book id {b!r} is not 1 to {BOOK_BYTES} characters of A-Z, 0-9 and single hyphens")
    return b.encode("ascii").ljust(BOOK_BYTES, b"\0")


def encode(state):
    out = bytearray(TAG)
    out += book(state["book"])
    out += position(state["batch"])
    out += state["scheduled_us"].to_bytes(8, "big")
    out += state["rule_version"].to_bytes(4, "big")
    ref = state["reference"]
    out += b"\x00" + bytes(8) if ref is None else b"\x01" + ref.to_bytes(8, "big")
    orders = sorted(state["orders"], key=lambda o: (o["seq"], int(o["id"], 16)))
    holders = sorted({int(o["account"], 16) for o in orders})
    rotation = {int(a, 16): n for a, n in state["rotation"].items()}
    out += len(holders).to_bytes(4, "big")
    for account in holders:
        out += account.to_bytes(16, "big") + rotation[account].to_bytes(8, "big")
    out += len(orders).to_bytes(4, "big")
    for o in orders:
        out += int(o["id"], 16).to_bytes(16, "big")
        out += int(o["account"], 16).to_bytes(16, "big")
        out += SIDES[o["side"]]
        out += o["price"].to_bytes(8, "big")
        out += o["lots"].to_bytes(8, "big")
        out += position(o["batch"])
    return bytes(out)


def commitment(state):
    return hashlib.sha256(encode(state)).hexdigest()


def move_to_another_holder(state):
    orders = state["orders"]
    o = next(o for o in orders if sum(x["account"] == o["account"] for x in orders) > 1)
    o["account"] = next(x["account"] for x in orders if x["account"] != o["account"])


def shift_batch_seq(state):
    state["orders"][0]["batch"]["seq"] += 1


def order_ids_in_encoding(state):
    enc = encode(state)
    n = int.from_bytes(enc[-4 - 73 * len(state["orders"]):][:4], "big")
    blocks = enc[len(enc) - 73 * n:]
    return [blocks[i * 73:i * 73 + 16].hex() for i in range(n)]


def swap_seqs(state):
    a, b = state["orders"][0], state["orders"][1]
    a["seq"], b["seq"] = b["seq"], a["seq"]


def main():
    vectors = json.loads(VECTORS.read_text())
    fails = 0
    generations = set()
    for v in vectors:
        enc = encode(v["state"]).hex()
        c = commitment(v["state"])
        ok = enc == v["encoding"] and c == v["commitment"]
        fails += not ok
        generations.add(len({o["batch"]["generation"] for o in v["state"]["orders"]} | {v["state"]["batch"]["generation"]}))
        print(f"{'PASS' if ok else 'FAIL'} {v['name']}: C = {c}")
    if max(generations) < 2:
        print("FAIL no vector spans two generations")
        fails += 1
    opposed = any(
        sorted(v["state"]["orders"], key=lambda o: o["seq"]) != sorted(v["state"]["orders"], key=lambda o: int(o["id"], 16))
        for v in vectors
    )
    wide = any(int(o[k], 16) >> 64 for v in vectors for o in v["state"]["orders"] for k in ("id", "account"))
    for ok, what in [(opposed, "order ids in an order opposed to their sequence numbers"), (wide, "ids with a nonzero upper half")]:
        fails += not ok
        print(f"{'PASS' if ok else 'FAIL'} a vector has {what}")
    base = next(v["state"] for v in vectors if len(v["state"]["orders"]) >= 2 and v["state"]["reference"] is not None)
    mutations = {
        "book id": lambda s: s.update(book="ETH-USDT"),
        "book id by one letter": lambda s: s.update(book="BTC-USDC"),
        "batch seq": lambda s: s["batch"].update(seq=s["batch"]["seq"] + 1),
        "batch generation": lambda s: s["batch"].update(generation="ee" * 16),
        "scheduled time": lambda s: s.update(scheduled_us=s["scheduled_us"] + 1),
        "rule version": lambda s: s.update(rule_version=s["rule_version"] + 1),
        "reference absent": lambda s: s.update(reference=None),
        "reference price": lambda s: s.update(reference=s["reference"] + 1),
        "rotation number": lambda s: s["rotation"].update({k: n + 1 for k, n in s["rotation"].items()}),
        "order id upper half": lambda s: s["orders"][0].update(id=f"{int(s['orders'][0]['id'], 16) ^ (1 << 100):032x}"),
        "order account, same holders": move_to_another_holder,
        "order batch sequence": shift_batch_seq,
        "order price": lambda s: s["orders"][0].update(price=s["orders"][0]["price"] + 1),
        "order lots": lambda s: s["orders"][0].update(lots=s["orders"][0]["lots"] + 1),
        "order side": lambda s: s["orders"][0].update(side="sell" if s["orders"][0]["side"] == "buy" else "buy"),
        "order batch generation": lambda s: s["orders"][0]["batch"].update(generation="ff" * 16),
        "order dropped": lambda s: s["orders"].pop(),
        "seq order swapped": swap_seqs,
    }
    for name, change in mutations.items():
        state = copy.deepcopy(base)
        change(state)
        same = commitment(state) == commitment(base)
        fails += same
        print(f"{'FAIL' if same else 'PASS'} changing {name} changes C")
    swapped = copy.deepcopy(base)
    swap_seqs(swapped)
    before, after = order_ids_in_encoding(base), order_ids_in_encoding(swapped)
    a, b = base["orders"][0]["id"], base["orders"][1]["id"]
    ok = before.index(a) > before.index(b) and after.index(a) < after.index(b) or before.index(a) < before.index(b) and after.index(a) > after.index(b)
    fails += not ok
    print(f"{'PASS' if ok else 'FAIL'} swapping two sequence numbers swaps those orders' places in the encoding")
    shuffled = copy.deepcopy(base)
    shuffled["orders"].reverse()
    same = commitment(shuffled) == commitment(base)
    fails += not same
    print(f"{'PASS' if same else 'FAIL'} listing the orders in another order leaves C unchanged")
    for bad in ["", "-", "BTC-USDT\0", "\0BTC-USDT", "btc-usdt", "BTC--USDT", "-BTC-USDT", "BTC-USDT-", "BTC_USDT", "BTC USDT", "BTC\u2013USDT", "B" * 41]:
        probe = copy.deepcopy(base)
        probe["book"] = bad
        try:
            commitment(probe)
        except Refused:
            print(f"PASS book id {bad!r} is refused")
        else:
            fails += 1
            print(f"FAIL book id {bad!r} is refused")
    for good in ["A1-B2-C3", "0", "B" * 40]:
        probe = copy.deepcopy(base)
        probe["book"] = good
        ok = commitment(probe) != commitment(base)
        fails += not ok
        print(f"{'PASS' if ok else 'FAIL'} book id {good!r} is taken and changes C")
    if fails:
        sys.exit(f"{fails} failed")


if __name__ == "__main__":
    main()
