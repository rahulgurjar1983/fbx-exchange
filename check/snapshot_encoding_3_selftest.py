import copy
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ENCODER = HERE / "snapshot_encoding_3.py"
STATE = json.loads((HERE / "snapshot_encoding_3_state.json").read_text())
A = "a1" * 16
B = "b2" * 16


def engine(s):
    return s["book"]["engine"]


def account(s, n):
    return engine(s)["accounts"][n][1]


def live(s, n):
    return engine(s)["live"][n][1]["open"]


PLANTS = {
    "format 2": lambda s: s.update(format=2),
    "record format 2": lambda s: s.update(journal_format=2),
    "rule version 2": lambda s: s.update(rule_version=2),
    "BTC at scale 4": lambda s: s["assets"][0].update(scale=4),
    "a third asset": lambda s: s["assets"].append({"asset": "ETH", "scale": 18}),
    "lot 1": lambda s: s["terms"].update(lot=1),
    "a strike": lambda s: s["terms"].update(strike=1),
    "an extra top-level key": lambda s: s.update(extra=1),
    "a missing book key": lambda s: s["book"].pop("launched_at"),
    "a 15-byte account": lambda s: engine(s)["accounts"][0].__setitem__(0, "a1" * 15),
    "an upper-case generation": lambda s: s["position"].update(gen=s["position"]["gen"].upper()),
    "a 31-byte hash": lambda s: s.update(hash="9d" * 31),
    "seq 0": lambda s: s["position"].update(seq=0),
    "seq 2^53": lambda s: s["position"].update(seq=2**53),
    "an order id of 0": lambda s: engine(s)["live"][0].__setitem__(0, 0),
    "a price of 2^53": lambda s: live(s, 0).update(price=2**53),
    "a negative balance": lambda s: account(s, 0)["funds"].update(btc_available=-1),
    "a balance of 2^64": lambda s: account(s, 0)["funds"].update(usdt_available=2**64),
    "a faucet day of 2^32": lambda s: account(s, 0).update(faucet_day=2**32),
    "a float lots": lambda s: live(s, 0).update(lots=1.0),
    "a bool lots": lambda s: live(s, 0).update(lots=True),
    "a string price": lambda s: live(s, 0).update(price="5990000"),
    "an unknown side": lambda s: live(s, 0).update(side="short"),
    "an unknown tif": lambda s: live(s, 0).update(tif="fok"),
    "an unknown reject": lambda s: account(s, 0)["answers"][3][1]["reply"].update(reason="nope"),
    "an unknown reply": lambda s: account(s, 0)["answers"][0][1].update(reply={"kind": "maybe"}),
    "an unknown gone state": lambda s: engine(s)["gone"][0][1].__setitem__(1, "lost"),
    "an unknown held asset": lambda s: live(s, 0)["held"].update(asset="ETH"),
    "an unknown request": lambda s: engine(s)["queued"][0].__setitem__(3, {"kind": "pause"}),
    "a modify without expected": lambda s: engine(s)["queued"][0][3].pop("expected"),
    "a cancel with a price": lambda s: engine(s)["queued"][1][3].update(price=1),
    "unsorted accounts": lambda s: engine(s)["accounts"].reverse(),
    "unsorted live orders": lambda s: engine(s)["live"].reverse(),
    "a repeated gone order": lambda s: engine(s)["gone"].append(copy.deepcopy(engine(s)["gone"][-1])),
    "unsorted placed second keys": lambda s: s["book"]["placed"].__setitem__(
        slice(0, 2), [s["book"]["placed"][1], s["book"]["placed"][0]]
    ),
    "unsorted opened accounts": lambda s: engine(s).update(opened_this_batch=[B, A]),
    "an unsorted cancel-all list": lambda s: account(s, 0)["answers"][0][1].update(
        reply={"kind": "cancel_all", "cancelled": [9, 3], "queued": []}
    ),
    "a pair with no value": lambda s: s["book"]["batches"].__setitem__(0, [15]),
    "a last clear with one item": lambda s: s["book"].update(last_clear=[5995000]),
    "a sealed batch with no orders key": lambda s: engine(s)["sealed"].pop("orders"),
    "queued requests stored on an open order": lambda s: live(s, 0).update(queued=[]),
    "sealed orders out of id order": lambda s: engine(s)["sealed"]["orders"].reverse(),
    "an engine queue whose seq falls": lambda s: engine(s)["queued"].reverse(),
    "1 satoshi available": lambda s: account(s, 0)["funds"].update(btc_available=1),
    "10,001 satoshis reserved": lambda s: account(s, 1)["funds"].update(btc_reserved=10001),
    "a sell holding 10,001 satoshis": lambda s: live(s, 0)["held"].update(amount=10001),
    "a batch position whose seq is not its key": lambda s: s["book"]["batches"][0][1].update(seq=16),
    "a live order whose id is not its key": lambda s: live(s, 0).update(id=12),
    "an open order whose batch has no batches entry": lambda s: live(s, 2).update(batch=99),
    "a missing batches entry": lambda s: s["book"]["batches"].pop(0),
    "a book with no sealed batch while the engine has one": lambda s: s["book"].update(sealed=None),
    "a book sealed at another batch": lambda s: s["book"].update(sealed=copy.deepcopy(s["book"]["batches"][0][1])),
    "a book reference other than the frozen one": lambda s: s["book"].update(reference=5990000),
    "a placed entry missing": lambda s: s["book"]["placed"].pop(),
    "a placed entry with no answer": lambda s: s["book"]["placed"].append([B, 3, {"gen": s["position"]["gen"], "seq": 36}]),
    "a sealed order priced unlike its live order": lambda s: engine(s)["sealed"]["orders"][0].update(price=5900000),
    "a sealed order that is not live": lambda s: engine(s)["sealed"]["orders"].append(
        {"id": 40, "account": B, "side": "buy", "price": 1, "lots": 1, "batch": 32, "seq": 40}
    ),
    "a sealed live order left out of the batch": lambda s: engine(s)["sealed"]["orders"].pop(0),
    "a sealed live order with no sealed batch": lambda s: (engine(s).update(sealed=None), s["book"].update(sealed=None)),
}


def after_an_outcome(s):
    for _, entry in engine(s)["live"]:
        entry["open"]["sealed"] = False
    engine(s).update(sealed=None, queued=[])
    s["book"].update(sealed=None)


TAKEN = {
    "a state after an outcome: no sealed batch, the last frozen reference kept": after_an_outcome,
}


def run(state, out):
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
        json.dump(state, f)
    return subprocess.run(
        [sys.executable, "-I", str(ENCODER), f.name, str(out)], capture_output=True, text=True
    )


def main():
    failures = []
    with tempfile.TemporaryDirectory() as work:
        out = Path(work) / "out.hex"
        r = run(STATE, out)
        if r.returncode != 0 or out.read_text() != (HERE / "snapshot_encoding_3.hex").read_text():
            failures.append("the fixed state does not encode to the committed snapshot_encoding_3.hex")
        for name, plant in PLANTS.items():
            state = copy.deepcopy(STATE)
            plant(state)
            r = run(state, Path(work) / "planted.hex")
            if r.returncode == 0 or not r.stdout.startswith("FAIL:"):
                failures.append(f"the encoder took a state with {name}")
        for name, change in TAKEN.items():
            state = copy.deepcopy(STATE)
            change(state)
            r = run(state, Path(work) / "taken.hex")
            if r.returncode != 0:
                failures.append(f"the encoder refused {name}: {r.stdout.strip()}")
    for f in failures:
        print(f"FAIL: {f}")
    if failures:
        return 1
    print(
        f"PASS: the fixed state encodes to the committed bytes; {len(PLANTS)} planted states refused;"
        f" {len(TAKEN)} other valid state taken"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
