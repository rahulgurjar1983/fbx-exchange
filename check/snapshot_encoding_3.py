import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
STATE = HERE / "snapshot_encoding_3_state.json"
OUT = HERE / "snapshot_encoding_3.hex"

MAX53 = 2**53 - 1
MAX64 = 2**64 - 1

SIDE = ["buy", "sell"]
TIF = ["gtc", "ioc"]
REJECT = [
    "no_reference", "collar", "too_large", "zero_size", "funds", "self_trade", "too_many_open",
    "unknown_account", "account_exists", "unknown_order", "already_filled", "already_cancelled",
    "already_expired", "changed_by_fill", "faucet_used", "outcome_pending",
]
GONE = ["filled", "cancelled", "expired"]
HELD = ["BTC", "USDT"]
ASSETS = [{"asset": "BTC", "scale": 8}, {"asset": "USDT", "scale": 6}]
TERMS = [
    ("product", "spot"), ("base", "BTC"), ("quote", "USDT"), ("settlement", "USDT"),
    ("tick", 10000), ("lot", 10000), ("max_lots", 10000000), ("rule_version", 1),
    ("expiry", None), ("strike", None), ("option_type", None), ("exercise_style", None),
    ("settlement_style", None), ("instrument_id", None),
]


class Refused(Exception):
    pass


def head(major, n):
    if n < 24:
        return bytes([major << 5 | n])
    for extra, width in ((24, 1), (25, 2), (26, 4), (27, 8)):
        if n < 256**width:
            return bytes([major << 5 | extra]) + n.to_bytes(width, "big")
    raise Refused(f"{n} does not fit a CBOR head")


def need(cond, what):
    if not cond:
        raise Refused(what)


def uint(v, low=0, high=MAX64, what="uint"):
    need(type(v) is int and low <= v <= high, f"{what}: {v!r} is not an integer from {low} to {high}")
    return head(0, v)


def text(v, allowed=None, what="text"):
    need(isinstance(v, str) and v.isascii(), f"{what}: {v!r} is not ASCII text")
    if allowed is not None:
        need(v in allowed, f"{what}: {v!r} is not one of {allowed}")
    b = v.encode()
    return head(3, len(b)) + b


def hexbytes(v, n, what):
    need(
        isinstance(v, str) and len(v) == 2 * n and all(c in "0123456789abcdef" for c in v),
        f"{what}: {v!r} is not {2 * n} lower-case hex",
    )
    return head(2, n) + bytes.fromhex(v)


def boolean(v, what):
    need(type(v) is bool, f"{what}: {v!r} is not a bool")
    return b"\xf5" if v else b"\xf4"


def null_or(v, enc):
    return b"\xf6" if v is None else enc(v)


def array(items, enc):
    need(isinstance(items, list), f"{items!r} is not an array")
    return head(4, len(items)) + b"".join(enc(i) for i in items)


def cmap(v, fields, what):
    need(isinstance(v, dict), f"{what}: {v!r} is not a map")
    need(set(v) == {k for k, _ in fields}, f"{what}: keys {sorted(v)} are not {[k for k, _ in fields]}")
    return head(5, len(fields)) + b"".join(text(k) + enc(v[k]) for k, enc in fields)


def pairs(v, keys, value, what):
    need(isinstance(v, list), f"{what}: {v!r} is not an array of pairs")
    seen = []
    out = head(4, len(v))
    for item in v:
        need(isinstance(item, list) and len(item) == len(keys) + 1, f"{what}: {item!r} is not a pair")
        seen.append(tuple(item[: len(keys)]))
        out += head(4, len(item)) + b"".join(enc(k) for enc, k in zip(keys, item)) + value(item[-1])
    need(seen == sorted(set(seen)), f"{what}: keys are not sorted rising and unique")
    return out


def account(v):
    return hexbytes(v, 16, "account")


def generation(v):
    return hexbytes(v, 16, "generation")


def seq(v):
    return uint(v, 1, MAX53, "seq")


def order_id(v):
    return uint(v, 1, MAX53, "order_id")


def batch(v):
    return uint(v, 1, MAX53, "batch")


def price(v):
    return uint(v, 0, MAX53, "price")


def lots(v):
    return uint(v, 0, MAX53, "lots")


def sats(v):
    need(type(v) is int and v % 10000 == 0, f"sats: {v!r} is not a whole number of lots (10,000 satoshis)")
    return uint(v, 0, MAX64, "sats")


def micros(v):
    return uint(v, 0, MAX64, "micros")


def time(v):
    return uint(v, 0, MAX64, "time")


def day(v):
    return uint(v, 0, 2**32 - 1, "day")


def client_id(v):
    return uint(v, 0, MAX53, "client_id")


def position(v):
    return cmap(v, [("gen", generation), ("seq", seq)], "position")


def request(v):
    need(isinstance(v, dict) and "kind" in v, f"request: {v!r} has no kind")
    if v["kind"] == "cancel":
        return cmap(v, [("kind", text)], "request")
    need(v["kind"] == "modify", f"request: kind {v['kind']!r} is not cancel or modify")
    return cmap(v, [("kind", text), ("price", price), ("lots", lots), ("expected", lots)], "request")


def rising_ids(v):
    need(isinstance(v, list) and v == sorted(set(v)), f"{v!r} is not rising and unique")
    return array(v, order_id)


REPLY = {
    "accepted": [("order", order_id)],
    "rejected": [("reason", lambda r: text(r, REJECT, "reject"))],
    "cancelled": [("order", order_id)],
    "modified": [("order", order_id)],
    "replaced": [("old", order_id), ("new", order_id)],
    "done": [],
    "queued": [("order", order_id)],
    "cancel_all": [("cancelled", rising_ids), ("queued", rising_ids)],
}


def reply(v):
    need(isinstance(v, dict) and v.get("kind") in REPLY, f"reply: {v!r} has no known kind")
    return cmap(v, [("kind", text)] + REPLY[v["kind"]], "reply")


def answer(v):
    return cmap(v, [("reply", reply), ("batch", lambda b: null_or(b, batch))], "answer")


def funds(v):
    return cmap(
        v,
        [("btc_available", sats), ("btc_reserved", sats), ("usdt_available", micros), ("usdt_reserved", micros)],
        "funds",
    )


def held(v):
    need(isinstance(v, dict) and v.get("asset") in HELD, f"held: {v!r} has no known asset")
    amount = sats if v["asset"] == "BTC" else micros
    return cmap(v, [("asset", text), ("amount", amount)], "held")


def open_order(v):
    return cmap(
        v,
        [
            ("id", order_id), ("side", lambda s: text(s, SIDE, "side")), ("price", price), ("lots", lots),
            ("batch", lambda b: null_or(b, batch)), ("seq", seq), ("tif", lambda t: text(t, TIF, "tif")),
            ("sealed", lambda b: boolean(b, "sealed")), ("held", held), ("fee_reserved", micros),
        ],
        "open_order",
    )


def order(v):
    return cmap(
        v,
        [
            ("id", order_id), ("account", account), ("side", lambda s: text(s, SIDE, "side")),
            ("price", price), ("lots", lots), ("batch", batch), ("seq", seq),
        ],
        "order",
    )


def account_state(v):
    return cmap(
        v,
        [
            ("funds", funds), ("faucet_day", lambda d: null_or(d, day)),
            ("answers", lambda a: pairs(a, [client_id], answer, "answers")),
        ],
        "account",
    )


def gone_entry(v):
    need(isinstance(v, list) and len(v) == 3, f"gone: {v!r} is not [account, gone, batch]")
    return head(4, 3) + account(v[0]) + text(v[1], GONE, "gone") + null_or(v[2], batch)


def by_id(orders):
    need(isinstance(orders, list), f"orders: {orders!r} is not an array")
    ids = [o.get("id") if isinstance(o, dict) else None for o in orders]
    need(all(type(i) is int for i in ids) and ids == sorted(set(ids)), "sealed orders are not by order id rising")
    return array(orders, order)


def sealed_batch(v):
    return cmap(
        v,
        [("batch", batch), ("reference", lambda r: null_or(r, price)), ("orders", by_id)],
        "sealed",
    )


def engine_queued(v):
    need(isinstance(v, list) and len(v) == 4, f"queued: {v!r} is not [seq, account, order, request]")
    return head(4, 4) + seq(v[0]) + account(v[1]) + order_id(v[2]) + request(v[3])


def engine_queue(v):
    need(isinstance(v, list), f"queued: {v!r} is not an array")
    seqs = [q[0] if isinstance(q, list) and q else None for q in v]
    need(all(type(x) is int for x in seqs) and seqs == sorted(seqs), "the engine queue's seq falls")
    return array(v, engine_queued)


def live_entry(key, v):
    need(isinstance(v, dict) and isinstance(v.get("open"), dict), f"live: {v!r} has no open order")
    need(v["open"].get("id") == key, f"live: open.id {v['open'].get('id')!r} is not its key {key!r}")
    return cmap(v, [("account", account), ("open", open_order)], "live")


def batch_entry(key, v):
    need(isinstance(v, dict) and v.get("seq") == key, f"batches: position {v!r} is not at seq {key!r}")
    return position(v)


def keyed_pairs(v, key, value, what):
    need(isinstance(v, list), f"{what}: {v!r} is not an array of pairs")
    for item in v:
        need(isinstance(item, list) and len(item) == 2, f"{what}: {item!r} is not a pair")
    keys = [k for k, _ in v]
    need(keys == sorted(set(keys)), f"{what}: keys are not sorted rising and unique")
    return head(4, len(v)) + b"".join(head(4, 2) + key(k) + value(k, x) for k, x in v)


def engine(v):
    return cmap(
        v,
        [
            ("accounts", lambda a: pairs(a, [account], account_state, "accounts")),
            ("live", lambda l: keyed_pairs(l, order_id, live_entry, "live")),
            ("gone", lambda g: pairs(g, [order_id], gone_entry, "gone")),
            ("rotation", lambda r: pairs(r, [account], batch, "rotation")),
            ("opened_this_batch", lambda o: (need(o == sorted(set(o)), "opened_this_batch is not rising"), array(o, account))[1]),
            ("sealed", lambda s: null_or(s, sealed_batch)),
            ("queued", engine_queue),
            ("fee_account", micros),
        ],
        "engine",
    )


def last_clear(v):
    need(isinstance(v, list) and len(v) == 2, f"last_clear: {v!r} is not [price, time]")
    return head(4, 2) + price(v[0]) + time(v[1])


def book(v):
    return cmap(
        v,
        [
            ("engine", engine),
            ("batches", lambda b: keyed_pairs(b, batch, batch_entry, "batches")),
            ("sealed", lambda s: null_or(s, position)),
            ("reference", lambda r: null_or(r, price)),
            ("placed", lambda p: pairs(p, [account, client_id], position, "placed")),
            ("last_clear", lambda c: null_or(c, last_clear)),
            ("last_scheduled", lambda t: null_or(t, time)),
            ("recovered_at", lambda t: null_or(t, time)),
            ("launched_at", lambda t: null_or(t, time)),
        ],
        "book",
    )


def fixed(expected, what):
    def enc(v):
        need(v == expected and type(v) is type(expected), f"{what}: {v!r} is not {expected!r}")
        return {int: uint, str: text}[type(expected)](v) if expected is not None else b"\xf6"

    return enc


def assets(v):
    need(v == ASSETS, f"assets: {v!r} is not {ASSETS!r}")
    return array(v, lambda a: cmap(a, [("asset", text), ("scale", uint)], "asset"))


def terms(v):
    return cmap(v, [(k, fixed(x, k)) for k, x in TERMS], "terms")


def snapshot(v):
    return cmap(
        v,
        [
            ("format", fixed(3, "format")),
            ("position", position),
            ("hash", lambda h: hexbytes(h, 32, "hash")),
            ("rule_version", fixed(1, "rule_version")),
            ("journal_format", fixed(1, "journal_format")),
            ("assets", assets),
            ("terms", terms),
            ("book", book),
        ],
        "snapshot",
    )


def consistent(state):
    bk = state["book"]
    eng = bk["engine"]
    known = {k for k, _ in bk["batches"]}
    named = [o["open"]["batch"] for _, o in eng["live"]]
    named += [g[2] for _, g in eng["gone"]]
    named += [b for _, b in eng["rotation"]]
    named += [a["batch"] for _, acc in eng["accounts"] for _, a in acc["answers"]]
    sealed = eng["sealed"]
    if sealed is not None:
        named += [sealed["batch"]] + [o["batch"] for o in sealed["orders"]]
    for b in named:
        need(b is None or b in known, f"batch {b} has no batches entry")
    need((bk["sealed"] is None) == (sealed is None), "book.sealed and engine.sealed disagree on whether a batch is sealed")
    live_sealed = {k: o for k, o in eng["live"] if o["open"]["sealed"]}
    if sealed is None:
        need(not live_sealed, "a live order is sealed but no batch is")
    else:
        need(bk["sealed"] == dict(bk["batches"])[sealed["batch"]], "book.sealed is not the sealed batch's position")
        need(bk["reference"] == sealed["reference"], "book.reference is not the sealed batch's frozen reference")
        need([o["id"] for o in sealed["orders"]] == sorted(live_sealed), "the sealed orders are not the sealed live orders")
        for o in sealed["orders"]:
            lo = live_sealed[o["id"]]
            view = {"account": lo["account"], **{k: lo["open"][k] for k in ("side", "price", "lots", "batch", "seq")}}
            need({k: o[k] for k in view} == view, f"sealed order {o['id']} differs from its live order")
    answered = sorted((a, c) for a, acc in eng["accounts"] for c, _ in acc["answers"])
    need(sorted((a, c) for a, c, _ in bk["placed"]) == answered, "placed does not match the answers")


def main():
    state_path = Path(sys.argv[1]) if len(sys.argv) > 1 else STATE
    out_path = Path(sys.argv[2]) if len(sys.argv) > 2 else OUT
    state = json.loads(state_path.read_text())
    try:
        data = snapshot(state)
        consistent(state)
    except Refused as e:
        print(f"FAIL: {e}")
        return 1
    digest = hashlib.sha256(data).hexdigest()
    out_path.write_text(f"{data.hex()}\nsha256 {digest}\n")
    print(f"PASS: {len(data)} bytes, sha256 {digest}, written to {out_path.name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
