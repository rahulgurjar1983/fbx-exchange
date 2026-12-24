import hashlib
import importlib.util
import json
import ipaddress
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
VERSIONS = {
    4: {"state": "snapshot_encoding_4_state.json", "out": "snapshot_encoding_4.hex", "prune": False},
    5: {"state": "snapshot_encoding_5_open_state.json", "out": "snapshot_encoding_5_open.hex", "prune": True},
}
STATE = HERE / VERSIONS[VERSION]["state"]
OUT = HERE / VERSIONS[VERSION]["out"]

MAX53 = 2**53 - 1
MAX64 = 2**64 - 1
AMOUNT = 2**126

SIDE = ["buy", "sell"]
TIF = ["gtc", "ioc"]
REJECT = [
    "no_reference", "collar", "too_large", "zero_size", "funds", "self_trade", "too_many_open",
    "unknown_account", "account_exists", "unknown_order", "already_filled", "already_cancelled",
    "already_expired", "changed_by_fill", "faucet_used", "outcome_pending", "frozen",
    "price_range", "value_too_large",
]
GONE = ["filled", "cancelled", "expired"]
HELD = ["BTC", "USDT"]
ASSETS = [{"asset": "BTC", "scale": 8}, {"asset": "ETH", "scale": 18}, {"asset": "TRX", "scale": 6}, {"asset": "USDT", "scale": 6}]
ASSET_IDS = ["BTC", "ETH", "TRX", "USDT"]
USER_ASSETS = ["BTC", "USDT"]
RAILS = [
    "BTC/bitcoin-regtest", "BTC/bitcoin-testnet4", "ETH/ethereum-anvil", "ETH/ethereum-sepolia", "TRX/tron-nile",
    "TRX/tron-tre", "USDT/ethereum-anvil", "USDT/ethereum-sepolia", "USDT/tron-nile", "USDT/tron-tre",
]
MAINNET_RAILS = ["BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"]
REHEARSAL_SETS = (["BTC/bitcoin-testnet4", "ETH/ethereum-sepolia", "USDT/ethereum-sepolia"], ["BTC/bitcoin-regtest", "ETH/ethereum-anvil", "USDT/ethereum-anvil"])
TETHER = "0xdac17f958d2ee523a2206206994597c13d831ec7"
BECH_SPEC = importlib.util.spec_from_file_location("bech32_bip350", HERE / "bech32_bip350.py")
BECH32 = importlib.util.module_from_spec(BECH_SPEC)
BECH_SPEC.loader.exec_module(BECH32)
NETWORKS_SPEC = importlib.util.spec_from_file_location("networks", HERE / "networks.py")
NETWORKS = importlib.util.module_from_spec(NETWORKS_SPEC)
NETWORKS_SPEC.loader.exec_module(NETWORKS)
ETHEREUM_NETWORKS = sorted(n for n in NETWORKS.NETWORKS if NETWORKS.is_ethereum(n))
MINIMUM = {"BTC": 10000, "USDT": 1000000, "ETH": 0, "TRX": 0}
HARD_MAXIMUM = {"BTC": 21_000_000 * 10**8, "ETH": 10**27, "TRX": 10**18, "USDT": 10**18}
DISPOSITION = ["credited", "suspense", "house", "foreign", "quarantined"]
STATES = ["requested", "cancelled", "sending", "in_flight", "completed", "failed", "ambiguous"]
EXECUTION_STATES_BEFORE = ["sending", "in_flight", "ambiguous"]
ATTEMPT_KIND = ["send", "bump", "cancel"]
RESULT = ["broadcast", "refused", "unknown"]
FEED = ["deposits"]
ADDRESS = re.compile(r"[A-Za-z0-9]{20,128}")
NETWORK = re.compile(r"[a-z0-9]+(-[a-z0-9]+)*")
HEX = "0123456789abcdef"
TERMS = [
    ("product", "spot"), ("base", "BTC"), ("quote", "USDT"), ("settlement", "USDT"),
    ("tick", 10000), ("lot", 10000), ("max_lots", 10000000), ("rule_version", (1, 2)),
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
    return amount(v, "sats")


def lot_sats(v):
    need(type(v) is int and v % 10000 == 0, f"lot_sats: {v!r} is not a whole number of lots (10,000 satoshis)")
    return amount(v, "lot_sats")


def micros(v):
    return amount(v, "micros")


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
        [("btc_available", sats), ("btc_reserved", lot_sats), ("usdt_available", micros), ("usdt_reserved", micros)],
        "funds",
    )


def held(v):
    need(isinstance(v, dict) and v.get("asset") in HELD, f"held: {v!r} has no known asset")
    amount = lot_sats if v["asset"] == "BTC" else micros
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


def kept_batches(eng):
    kept = [o["open"]["batch"] for _, o in eng["live"]]
    kept += [b for _, b in eng["rotation"]]
    sealed = eng["sealed"]
    if sealed is not None:
        kept += [sealed["batch"]] + [o["batch"] for o in sealed["orders"]]
    return {b for b in kept if b is not None}


def named_batches(eng):
    named = [o["open"]["batch"] for _, o in eng["live"]]
    named += [g[2] for _, g in eng["gone"]]
    named += [b for _, b in eng["rotation"]]
    named += [a["batch"] for _, acc in eng["accounts"] for _, a in acc["answers"]]
    sealed = eng["sealed"]
    if sealed is not None:
        named += [sealed["batch"]] + [o["batch"] for o in sealed["orders"]]
    return [b for b in named if b is not None]


def projected(v, key, value, keep, what):
    keyed_pairs(v, key, value, what)
    return keyed_pairs([p for p in v if p[0] in keep], key, value, what)


def book_batches(v):
    if not VERSIONS[VERSION]["prune"]:
        return lambda b: keyed_pairs(b, batch, batch_entry, "batches")
    kept = kept_batches(v["engine"])
    return lambda b: projected(b, batch, batch_entry, kept, "batches")


def book(v):
    batches = book_batches(v)
    return cmap(
        v,
        [
            ("engine", engine),
            ("batches", batches),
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
    if isinstance(expected, tuple):
        def one_of(v):
            need(type(v) is int and v in expected, f"{what}: {v!r} is not one of {expected!r}")
            return uint(v)

        return one_of

    def enc(v):
        need(v == expected and type(v) is type(expected), f"{what}: {v!r} is not {expected!r}")
        return {int: uint, str: text}[type(expected)](v) if expected is not None else b"\xf6"

    return enc


def assets(v):
    need(v == ASSETS, f"assets: {v!r} is not {ASSETS!r}")
    return array(v, lambda a: cmap(a, [("asset", text), ("scale", uint)], "asset"))


def terms(v):
    return cmap(v, [(k, fixed(x, k)) for k, x in TERMS], "terms")


def amount(v, what="amount"):
    if type(v) is int and v > MAX64:
        need(v <= AMOUNT, f"{what}: {v!r} is above 2^126")
        magnitude = v.to_bytes((v.bit_length() + 7) // 8, "big")
        return head(6, 2) + head(2, len(magnitude)) + magnitude
    return uint(v, 0, MAX64, what)


def positive(what):
    def enc(v):
        need(type(v) is int and v > 0, f"{what}: {v!r} is not above 0")
        return amount(v, what)

    return enc


def signed(v, what="signed"):
    need(isinstance(v, list) and len(v) == 2 and type(v[0]) is bool, f"{what}: {v!r} is not [negative, magnitude]")
    need(not (v[0] and v[1] == 0), f"{what}: negative zero")
    return head(4, 2) + boolean(v[0], what) + amount(v[1], what)


def nonzero_signed(what):
    def enc(v):
        encoded = signed(v, what)
        need(v[1] != 0, f"{what}: {v!r} is a zero entry")
        return encoded

    return enc


def signed_value(v):
    return -v[1] if v[0] else v[1]


def asset(v):
    return text(v, ASSET_IDS, "asset")


def user_asset(v):
    return text(v, USER_ASSETS, "user_asset")


def rail(v):
    return text(v, RAILS + MAINNET_RAILS, "rail")


def address(v):
    need(isinstance(v, str) and ADDRESS.fullmatch(v) is not None, f"address: {v!r} is not 20 to 128 letters and digits")
    return text(v)


def canonical(v):
    return json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def identity_of(v):
    need(isinstance(v, str), f"identity: {v!r} is not text")
    try:
        ident = json.loads(v)
    except ValueError:
        raise Refused(f"identity: {v!r} is not JSON")
    need(isinstance(ident, dict) and set(ident) == {"amount", "k", "network", "to", "token", "txid"}, f"identity: {v!r} does not have section 4's fields")
    need(canonical(ident) == v, f"identity: {v!r} is not canonical JSON")
    need(isinstance(ident["amount"], str) and re.fullmatch(r"0|[1-9][0-9]*", ident["amount"]) is not None and int(ident["amount"]) <= 2**256 - 1, "identity: amount is not a decimal string up to 2^256 - 1")
    need(type(ident["k"]) is int and 0 <= ident["k"] <= MAX53, "identity: k is not 0 to 2^53 - 1")
    need(isinstance(ident["network"], str) and NETWORK.fullmatch(ident["network"]) is not None, "identity: network is not a network id")
    need(isinstance(ident["to"], str) and ADDRESS.fullmatch(ident["to"]) is not None, "identity: to is not an address")
    need(ident["token"] is None or (isinstance(ident["token"], str) and ADDRESS.fullmatch(ident["token"]) is not None), "identity: token is not an address or null")
    need(isinstance(ident["txid"], str) and len(ident["txid"]) == 64 and all(c in HEX for c in ident["txid"]), "identity: txid is not 64 hex")
    return ident


def identity(v):
    identity_of(v)
    return text(v)


def block(v):
    return cmap(v, [("hash", lambda h: hexbytes(h, 32, "block hash")), ("height", lambda n: uint(n, 0, MAX53, "height"))], "block")


def txid(v):
    return hexbytes(v, 32, "txid")


def tx(v):
    need(isinstance(v, str) and len(v) % 2 == 0 and 2 <= len(v) <= 2**20 and all(c in HEX for c in v), f"tx: {str(v)[:40]!r} is not 1 to 2^19 bytes of lower-case hex")
    return head(2, len(v) // 2) + bytes.fromhex(v)


def ledger_id(role, a):
    return "ff" + role + a.encode().hex().rjust(28, "0")


LEDGERS = {ledger_id(role, a): (role, a) for role in ("01", "02") for a in ASSET_IDS}


def ledger(v):
    need(v in LEDGERS, f"ledger: {v!r} is not a house or suspense id")
    return account(v)


def occurrence(v):
    return uint(v, 1, MAX53, "occurrence")


def attempt_number(v):
    return uint(v, 1, MAX53, "attempt")


def short_text(v, what):
    need(isinstance(v, str) and 1 <= len(v) <= 1024 and not any(ord(c) < 32 or 127 <= ord(c) < 160 for c in v), f"{what}: {v!r} is not 1 to 1,024 code points without control characters")
    b = v.encode()
    return head(3, len(b)) + b


def rising(v, key, what):
    need(isinstance(v, list), f"{what}: {v!r} is not an array")
    keys = [key(x) for x in v]
    need(keys == sorted(set(keys)), f"{what}: entries are not rising and unique")


def rails(v):
    need(isinstance(v, list), f"rails: {v!r} is not an array")
    for r in v:
        need(isinstance(r, dict) and isinstance(r.get("rail"), str), f"rails: {r!r} has no rail")
    rising(v, lambda r: r["rail"], "rails")
    names = [r["rail"] for r in v]
    need(not any(r in MAINNET_RAILS for r in names) or all(r in MAINNET_RAILS for r in names), "rails: mainnet and test rails cannot be mixed")
    for r in v:
        if r["rail"] == "USDT/ethereum":
            need(r.get("token") == TETHER, "rails: USDT/ethereum token is not Tether's pinned contract")
    return array(v, lambda r: cmap(r, [("rail", rail), ("minimum", amount), ("token", lambda t: null_or(t, address))], "rail"))


def operators(v):
    need(isinstance(v, list) and len(v) == 2 and v[0] < v[1], f"operators: {v!r} is not two keys rising and differing")
    return array(v, lambda k: hexbytes(k, 32, "operator_key"))


def limits(v):
    need(isinstance(v, list) and len(v) == 4 and all(isinstance(e, list) and len(e) == 5 for e in v), f"limits: {v!r} is not four [asset, ceiling, day, exchange_day, net]")
    need([e[0] for e in v] == ASSET_IDS, "limits: not one entry per asset, by asset rising")
    return array(v, lambda e: head(4, 5) + asset(e[0]) + amount(e[1], "ceiling") + b"".join(null_or(x, lambda d, w=w: amount(d, w)) for x, w in zip(e[2:], ("day", "exchange_day", "net"))))


def markets(v):
    def entry(e):
        need(isinstance(e, list) and len(e) == 6, f"markets: {e!r} is not [book, max_lots, max_open, max_price, max_value, min_price]")
        book_id, max_lots, max_open, max_price, max_value, min_price = e
        need(type(min_price) is int and type(max_price) is int and min_price <= max_price, f"markets: min_price {min_price!r} is above max_price {max_price!r}")
        need(type(max_value) is int and 1 <= max_value <= 10**14, f"markets: max_value {max_value!r} is not from 1 to 10^14")
        return (
            head(4, 6) + text(book_id, ["BTC-USDT"], "book") + uint(max_lots, 1, 10_000_000, "max_lots") + uint(max_open, 1, 200, "max_open")
            + uint(max_price, 1, 10_000_000_000, "max_price") + amount(max_value, "max_value") + uint(min_price, 1, 10_000_000_000, "min_price")
        )

    need(isinstance(v, list) and len(v) == 1, f"markets: {v!r} is not one entry, BTC-USDT")
    return array(v, entry)


def markets_consistent(state):
    version, now, upcoming = state["rule_version"], state["markets"], state["markets_next"]
    if version == 2:
        need(now is not None, "markets: a version-2 open batch has no market limits in force")
    else:
        need(now is None, "markets: a version-1 open batch, between an upgrade and its first seal, has market limits in force")
        need(upcoming is not None, "markets_next: a version-1 open batch after an upgrade has no market limits waiting")
    need(upcoming is None or upcoming != now, "markets_next: equal to markets, which clears it (section 9)")


def limits_consistent(state):
    for asset_id, ceiling, day, exchange_day, net in state["limits"]:
        minimum = max([r["minimum"] for r in state["rails"] if asset_of(r["rail"]) == asset_id] or [0])
        need(1 <= ceiling, f"limits: {asset_id}'s ceiling {ceiling} is below 1")
        need(ceiling <= HARD_MAXIMUM[asset_id], f"limits: {asset_id}'s ceiling {ceiling} is above its hard maximum")
        need(ceiling >= minimum, f"limits: {asset_id}'s ceiling {ceiling} is below its rails' minimum {minimum}")
        if asset_id in ("BTC", "USDT"):
            need(day is not None and day <= ceiling, f"limits: {asset_id}'s day {day} is not at most its ceiling")
            for name, cap in (("exchange_day", exchange_day), ("net", net)):
                need(cap is None or cap <= HARD_MAXIMUM[asset_id], f"limits: {asset_id}'s {name} {cap} is above its hard maximum")
            if "pilot" in state:
                deposit_day = dict(state["pilot"]["deposit_day"]).get(asset_id)
                caps = [PILOT_MAXIMUM[asset_id][k] for k in ("day", "exchange_day", "net")]
                need(deposit_day is None or deposit_day <= PILOT_MAXIMUM[asset_id]["deposit_day"], f"limits: {asset_id} pilot caps")
                need(all(x is not None and x <= cap for x, cap in zip((day, exchange_day, net), caps)), f"limits: {asset_id} pilot caps")
        else:
            need(day is None, f"limits: {asset_id} is a gas asset with a day")
            need(exchange_day is None and net is None, f"limits: {asset_id} is a gas asset with an exchange_day or a net")
    c = state["custody"]
    kept = dict(c["exchange_daily"])
    need(set(kept) == {a for _, a, _ in c["daily"]}, f"exchange_daily: {sorted(kept)} is not exactly the assets with a daily entry")
    for asset_id, entry in kept.items():
        days = [d for _, a, d in c["daily"] if a == asset_id]
        latest = max(d["day"] for d in days)
        same = sum(d["amount"] for d in days if d["day"] == latest)
        need(entry == {"day": latest, "amount": same}, f"exchange_daily: {asset_id}'s {entry} is not the accounts' latest day {latest} and its sum {same}")


def proof(v, ethereum=False):
    need(isinstance(v, list) and v, "proof: not a non-empty array")
    rising(v, lambda e: e.get("attempt") if isinstance(e, dict) else None, "proof")
    def spenders(s):
        need(isinstance(s, list) and s, "proof: spenders is empty")
        rising(s, lambda x: x.get("txid") if isinstance(x, dict) else None, "spenders")
        fields = [("block", block), ("gas", lambda g: null_or(g, gas)), ("txid", txid)] if PILOT_RULES["on"] and ethereum else [("block", block), ("txid", txid)]
        return array(s, lambda x: cmap(x, fields, "spender"))
    return array(v, lambda e: cmap(e, [("attempt", attempt_number), ("spenders", spenders)], "proof entry"))


def attempt(v):
    return cmap(
        v,
        [
            ("kind", lambda k: text(k, ATTEMPT_KIND, "attempt_kind")), ("tx", tx), ("txid", txid), ("network_fee", amount),
            ("change", lambda c: null_or(c, lambda n: uint(n, 0, MAX53, "change"))), ("expiry", lambda t: null_or(t, time)),
            ("sent", lambda b: boolean(b, "sent")),
        ],
        "attempt",
    )


def broadcast(v):
    need(isinstance(v, dict), f"broadcast: {v!r} is not a map")
    need(v.get("reason") is None or v.get("result") == "refused", "broadcast: a reason without refused")
    return cmap(
        v,
        [("attempt", attempt_number), ("result", lambda r: text(r, RESULT, "result")), ("reason", lambda r: null_or(r, lambda x: short_text(x, "reason")))],
        "broadcast",
    )


SETTLED = [("attempt", attempt_number), ("occurrence", occurrence), ("txid", txid), ("block", block), ("network_fee", amount), ("live", lambda b: boolean(b, "live"))]


def gas(v):
    out = cmap(v, [("effective_price", amount), ("used", amount)], "gas")
    need(v["used"] >= 21000 and v["effective_price"] >= 1, "gas: used below 21,000 or effective_price below 1")
    return out


def gas_fee(g):
    return g["used"] * g["effective_price"]


def rail_gas(ethereum, what):
    def enc(g):
        if ethereum:
            return gas(g)
        need(g is None, f"{what}: a gas map on a Bitcoin rail")
        return b"\xf6"
    return enc


PILOT_RULES = {"on": False}
PILOT_RULES_KEYS = ["house_operations", "executions", "indices", "sender_nonces"]


def settled(v, what, ethereum=False):
    rising(v, lambda e: (e.get("attempt"), e.get("occurrence")) if isinstance(e, dict) else None, what)
    fields = SETTLED + [("gas", rail_gas(ethereum, what))] if PILOT_RULES["on"] else SETTLED
    return array(v, lambda e: cmap(e, fields, what))


def failures(v, ethereum=False):
    rising(v, lambda e: e.get("occurrence") if isinstance(e, dict) else None, "failures")
    return array(v, lambda e: cmap(e, [("occurrence", occurrence), ("live", lambda b: boolean(b, "live")), ("proof", lambda x: proof(x, ethereum)), ("network_fee", amount)], "failure"))


def attempt_fields(mainnet, ethereum=False):
    fields = [
            ("attempts", lambda a: pairs(a, [attempt_number], attempt, "prepared attempts") if mainnet else array(a, attempt)),
            ("broadcasts", lambda b: array(b, broadcast)), ("completions", lambda c: settled(c, "completions", ethereum)),
            ("paid_twice", lambda p: settled(p, "paid_twice", ethereum)), ("failures", lambda f: failures(f, ethereum)),
        ]
    if mainnet:
        fields += [("newest_broadcast", lambda x: pairs(x, [attempt_number], lambda r: text(r, RESULT, "newest broadcast result"), "newest broadcast")), ("resolutions", lambda r: resolutions(r, ethereum))]
    return fields


def withdrawal(v, mainnet=False):
    fields = [
            ("account", account), ("rail", rail), ("to", address), ("amount", amount), ("fee", amount), ("client_id", client_id),
            ("state", lambda s: text(s, STATES, "state")),
        ]
    ethereum = isinstance(v, dict) and isinstance(v.get("rail"), str) and "/" in v["rail"] and NETWORKS.is_ethereum(network_of(v["rail"]))
    return cmap(v, fields + attempt_fields(mainnet, ethereum), "withdrawal")


def house_operation(v):
    fields = [
            ("kind", lambda k: text(k, ["sweep", "top_up"], "house operation kind")), ("client_id", client_id), ("rail", rail), ("address", address), ("amount", positive("house operation amount")),
            ("sweep", lambda x: null_or(x, seq)), ("state", lambda s: text(s, STATES, "state")),
        ]
    out = cmap(v, fields + attempt_fields(True, True), "house operation")
    need((v["kind"] == "top_up") == (v["sweep"] is not None), "house operation: a top-up names its sweep, a sweep names none")
    need(asset_of(v["rail"]) == ("USDT" if v["kind"] == "sweep" else "ETH") and NETWORKS.is_ethereum(network_of(v["rail"])), "house operation: not on its asset's Ethereum rail")
    return out


def execution(v):
    need(isinstance(v, list) and len(v) == 4, "execution: not [id, attempt, occurrence, map]")
    fields = [("txid", txid), ("block", block), ("gas", gas), ("network_fee", amount), ("live", lambda b: boolean(b, "live")), ("state_before", lambda x: text(x, EXECUTION_STATES_BEFORE, "execution state_before")), ("untouched", lambda b: boolean(b, "execution untouched"))]
    out = head(4, 4) + seq(v[0]) + attempt_number(v[1]) + occurrence(v[2]) + cmap(v[3], fields, "execution")
    need(v[3]["network_fee"] == v[3]["gas"]["used"] * v[3]["gas"]["effective_price"], "execution: network_fee is not gas used times effective price")
    return out


def pilot_rules_fields():
    def executions(xs):
        need(isinstance(xs, list), "executions: not an array")
        out = array(xs, execution)
        rising(xs, lambda x: (x[0], x[1], x[2]), "executions")
        return out
    def indices(xs):
        return pairs(xs, [lambda n: text(n, ETHEREUM_NETWORKS, "index network")], lambda i: uint(i, 1, 2**31, "next index"), "indices")
    def sender_nonces(xs):
        need(isinstance(xs, list) and all(isinstance(x, list) and len(x) == 3 for x in xs), "sender_nonces: not an array of [network, address, nonce]")
        rising(xs, lambda x: (x[0], x[1]), "sender_nonces")
        return array(xs, lambda x: head(4, 3) + text(x[0], ETHEREUM_NETWORKS, "sender network") + address(x[1]) + uint(x[2], 0, MAX53, "consumed nonce"))
    return [("house_operations", lambda x: pairs(x, [seq], house_operation, "house operations")), ("executions", executions), ("indices", indices), ("sender_nonces", sender_nonces)]


DEPOSIT_DAY_KEYS = ["deposit_day", "deposit_daily"]
PILOT_MAXIMUM = {"BTC": {"deposit_day": 270_000, "day": 2_700_000, "exchange_day": 2_700_000, "net": 450_000}, "USDT": {"deposit_day": 100_000_000, "day": 1_000_000_000, "exchange_day": 1_000_000_000, "net": 250_000_000}}


def deposit_day_fields():
    def per_asset(xs):
        return pairs(xs, [lambda a: text(a, ["BTC", "USDT"], "deposit_day asset")], amount, "deposit_day")
    def daily(xs):
        def entry(e):
            need(isinstance(e, list) and len(e) == 4, "deposit_daily: not [account, asset, map day, amount]")
            return head(4, 4) + account(e[0]) + text(e[1], ["BTC", "USDT"], "deposit_daily asset") + cmap(e[2], [("day", lambda n: uint(n, 0, MAX53, "deposit day"))], "deposit_daily entry") + amount(e[3])
        need(isinstance(xs, list) and all(isinstance(e, list) and len(e) == 4 for e in xs), "deposit_daily: not an array of [account, asset, map day, amount]")
        out = array(xs, entry)
        rising(xs, lambda x: (x[0], x[1]), "deposit_daily")
        return out
    return [("clock_high", time), ("deposit_day", per_asset), ("deposit_daily", daily)]


SWITCHES = ["market_halt", "deposits_stop", "withdrawals_stop"]


def listed_book(v):
    need(v == "BTC-USDT", f"kill_switches: market_halt's book {v!r} is not the listed book")
    return text(v)


def every_rail(v):
    need(v is None, f"kill_switches: a stop's rail {v!r} is not null, every rail")
    return b"\xf6"


SWITCH_SCOPE = {"market_halt": ("book", listed_book), "deposits_stop": ("rail", every_rail), "withdrawals_stop": ("rail", every_rail)}


def kill_switch_fields():
    def switch_nonces(xs):
        rising(xs, lambda x: x, "switch nonces")
        return array(xs, lambda n: hexbytes(n, 16, "switch nonce"))
    def held_arrivals(xs):
        need(isinstance(xs, list) and all(isinstance(x, list) and len(x) == 4 for x in xs), "held: not an array of [position, identity, occurrence, seat]")
        out = array(xs, lambda x: head(4, 4) + position(x[0]) + identity(x[1]) + occurrence(x[2]) + account(x[3]))
        rising(xs, lambda x: x[0]["seq"], "held")
        need(len({x[1] for x in xs}) == len(xs), "held: an identity is held twice")
        return out
    return [
        ("kill_switches", lambda x: cmap(x, [(k, lambda v, k=k: null_or(v, lambda e: cmap(e, [("position", position), SWITCH_SCOPE[k]], f"kill_switches {k}"))) for k in SWITCHES], "kill_switches")),
        ("switch_nonces", lambda x: cmap(x, [("stop", switch_nonces), ("resume", switch_nonces)], "switch_nonces")),
        ("held", held_arrivals),
        ("certification_profile", lambda b: boolean(b, "certification_profile")),
    ]


def kill_switches_consistent(state):
    p, c = state["pilot"], state["custody"]
    at = state["position"]["seq"]
    active = [v["position"]["seq"] for v in p["kill_switches"].values() if v is not None]
    need(all(n <= at for n in active), "kill_switches: an active stop after the snapshot")
    need(len(set(active)) == len(active), "kill_switches: two switches share one stop")
    nonces = p["switch_nonces"]
    need(len(nonces["stop"]) == len(nonces["resume"]) + len(active), "switch_nonces: the stops are not the resumes plus the active stops")
    dispositions = dict(c["dispositions"])
    bound = {(a, r, address) for a, r, address in c["addresses"]}
    for pos, ident, number, seat in p["held"]:
        need(pos["seq"] <= at, "held: a disposition after the snapshot")
        d = dispositions.get(ident)
        need(d is not None and d["occurrence"] == number and d["kind"] == "suspense" and d["live"] and d["credited_to"] is None and d["reason"] == "rail_stopped", "held: not a live, uncredited rail_stopped suspense entry")
        need((seat, d["rail"], json.loads(ident)["to"]) in bound, "held: its seat is not the address's bound seat")


def disposition(v, mainnet=False):
    fields = [
            ("occurrence", occurrence), ("kind", lambda k: text(k, DISPOSITION, "disposition")), ("account", lambda a: null_or(a, account)),
            ("asset", lambda a: null_or(a, asset)), ("block", block), ("live", lambda b: boolean(b, "live")),
            ("credited_to", lambda a: null_or(a, account)),
        ]
    if mainnet:
        fields += [("rail", rail), ("reason", lambda x: null_or(x, lambda y: text(y, ["below_minimum", "over_limit", "unknown_origin", "rail_stopped", "unassigned_address", "wrong_asset", "over_ceiling", "over_flow"], "disposition reason"))), ("origin", lambda x: null_or(x, origin)), ("inventory_origin", lambda x: null_or(x, lambda y: boolean(y, "inventory origin")))]
    return cmap(v, fields, "disposition")


def origin(v):
    need(isinstance(v, list) and v, "origin: empty or not an array")
    out = array(v, lambda x: null_or(x, address))
    need(v.count(None) <= 1 and (None not in v or v[0] is None), "origin: null must be unique and first")
    addresses = [x for x in v if x is not None]
    need(addresses == sorted(set(addresses)), "origin: addresses not sorted and unique")
    return out


def resolutions(v, ethereum=False):
    fields = [("attempt", attempt_number), ("occurrence", occurrence), ("outcome", lambda x: text(x, ["paid", "not_paid"], "resolution outcome")), ("block", block), ("network_fee", amount), ("before", lambda x: text(x, ["sending", "in_flight", "ambiguous"], "resolution before")), ("started_at", position), ("ended_at", lambda x: null_or(x, position)), ("untouched", lambda x: boolean(x, "resolution untouched"))]
    if PILOT_RULES["on"]:
        fields.append(("gas", rail_gas(ethereum, "resolution")))
    out = array(v, lambda e: cmap(e, fields, "resolution"))
    rising(v, lambda e: (e["attempt"], e["occurrence"]), "resolutions")
    return out


def house_addresses(v):
    need(isinstance(v, list) and all(isinstance(x, list) and len(x) == 3 for x in v), "house_addresses: not an array of [rail, address, asset]")
    rising(v, tuple, "house_addresses")
    return array(v, lambda x: head(4, 3) + rail(x[0]) + address(x[1]) + asset(x[2]))


def mainnet_address(r, a, tokens=()):
    address(a)
    if NETWORKS.is_bitcoin(network_of(r)):
        part = NETWORKS.bitcoin_part(network_of(r))
        version, program = BECH32.decode(part, a)
        ok = version is not None and (version, len(program)) in ((0, 20), (1, 32)) and BECH32.encode(part, version, program) == a
    else:
        ok = NETWORKS.is_ethereum(network_of(r)) and re.fullmatch(r"0x[0-9a-f]{40}", a) is not None and a not in ("0x" + "0" * 40, TETHER, *tokens)
    need(ok, "mainnet address: not canonical for its rail")


def snapshot_tokens(state):
    return tuple(r["token"] for r in state["rails"] if r["token"] is not None)


def wallet_event(e):
    out = cmap(e, [("kind", lambda x: text(x, ["added", "removed", "confirmed"], "wallet event kind")), ("position", position), ("recovery", lambda x: null_or(x, generation))], "wallet event")
    need((e["kind"] == "confirmed") == (e["recovery"] is not None), "wallet event: recovery only for a confirmation")
    return out


def wallet(v):
    def events(es):
        need(isinstance(es, list) and len(es) > 0, "wallet events: empty")
        out = array(es, wallet_event)
        need([e["position"]["seq"] for e in es] == sorted(set(e["position"]["seq"] for e in es)), "wallet events: positions not rising and unique")
        need(es[0]["kind"] == "added", "wallet events: first is not added")
        return out
    return cmap(v, [("state", lambda x: text(x, ["pending", "active", "suspended", "removed"], "wallet state")), ("active_at", time), ("added_time", time), ("time_high", time), ("recovery", lambda x: null_or(x, generation)), ("events", events)], "owner wallet")


def pilot(v):
    def wallets(xs):
        return pairs(xs, [rail, address], wallet, "owner_wallets")
    def enrolled(xs):
        out = pairs(xs, [lambda x: text(x, ["auditor", "maker", "retail-1", "retail-2"], "seat")], account, "enrolled")
        need(len({x[1] for x in xs}) == len(xs) and all(x[1] not in LEDGERS for x in xs), "enrolled: account repeated or ledger")
        return out
    def flags(xs):
        return pairs(xs, [rail], lambda f: cmap(f, [("paused", lambda b: boolean(b, "rail paused")), ("closing", lambda b: boolean(b, "rail closing")), ("funding_stop", lambda b: boolean(b, "rail funding_stop"))], "rail flags"), "rail flags")
    def houses(xs):
        return pairs(xs, [rail, address, asset], position, "house records")
    def inputs(x):
        if type(x) is int:
            return uint(x, 0, MAX53, "authorization nonce")
        need(isinstance(x, list) and x, "authorization outpoints: empty or not an array")
        out = array(x, lambda e: cmap(e, [("txid", txid), ("vout", lambda n: uint(n, 0, 2**32 - 1, "vout"))], "outpoint"))
        rising(x, lambda e: (e["txid"], e["vout"]), "authorization outpoints")
        return out
    def authorization(a):
        fields = [("kind", lambda x: text(x, ATTEMPT_KIND, "authorization kind")), ("destination", address), ("amount", amount), ("inputs_or_nonce", inputs), ("fence", lambda x: uint(x, 1, MAX53, "authorization fence")), ("position", position), ("time", time), ("time_high", time), ("live", lambda x: boolean(x, "authorization live"))]
        return cmap(a, fields, "authorization")
    fields = [("owner_wallets", wallets), ("enrolled", enrolled), ("rail_flags", flags), ("house_records", houses), ("authorizations", lambda x: pairs(x, [seq, attempt_number], authorization, "authorizations")), ("highest_fence", lambda x: null_or(x, lambda n: uint(n, 1, MAX53, "highest fence"))), ("launch_hash", lambda h: hexbytes(h, 32, "launch hash"))]
    if PILOT_RULES["on"]:
        fields += pilot_rules_fields()
    fields += deposit_day_fields()
    fields += kill_switch_fields()
    return cmap(v, fields, "pilot")


def nonces(v):
    rising(v, lambda x: x, "nonces")
    return array(v, lambda n: hexbytes(n, 16, "nonce"))


def paused(v):
    rising(v, lambda x: x, "paused")
    return array(v, asset)


def custody(v, mainnet=False):
    return cmap(
        v,
        [
            ("ledgers", lambda x: pairs(x, [ledger], nonzero_signed("ledgers"), "ledgers")),
            ("held", lambda x: pairs(x, [account, user_asset], positive("held"), "held")),
            ("debt", lambda x: pairs(x, [account, user_asset], positive("debt"), "debt")),
            ("fees", lambda x: pairs(x, [asset], positive("fees"), "fees")),
            ("daily", lambda x: pairs(x, [account, user_asset], lambda d: cmap(d, [("day", day), ("amount", amount)], "daily"), "daily")),
            ("exchange_daily", lambda x: pairs(x, [user_asset], lambda d: cmap(d, [("day", day), ("amount", amount)], "exchange_daily"), "exchange_daily")),
            ("addresses", lambda x: pairs(x, [account, rail], address, "addresses")),
            ("house_addresses", house_addresses),
            ("dispositions", lambda x: pairs(x, [identity], lambda d: disposition(d, mainnet), "dispositions")),
            ("withdrawals", lambda x: pairs(x, [seq], lambda w: withdrawal(w, mainnet), "withdrawals")),
            ("client_ids", lambda x: pairs(x, [account, client_id], seq, "client_ids")),
            ("cursors", lambda x: pairs(x, [rail, lambda f: text(f, FEED, "feed")], block, "cursors")),
            ("nonces", nonces),
            ("reconciled", lambda x: pairs(x, [asset], lambda r: cmap(r, [("cut", position), ("difference", signed), ("adjusted_since", lambda b: boolean(b, "adjusted_since"))], "reconciled"), "reconciled")),
            ("paused", paused),
            ("baseline", lambda x: pairs(x, [asset], positive("baseline"), "baseline")),
            ("adjusted", lambda x: pairs(x, [asset], nonzero_signed("adjusted"), "adjusted")),
            ("flow", lambda x: pairs(x, [asset], positive("flow"), "flow")),
            ("net", lambda x: pairs(x, [user_asset], nonzero_signed("net"), "net")),
        ],
        "custody",
    )


def confirmed(v):
    return cmap(v, [("last", lambda p: null_or(p, position)), ("unconfirmed", lambda p: null_or(p, position))], "confirmed")


def keys(v):
    def permissions(p):
        need(p in (["read"], ["read", "trade"], ["read", "withdraw"], ["read", "trade", "withdraw"]), "key permissions")
        return array(p, text)
    def ranges(r):
        need(isinstance(r, list) and all(isinstance(x, str) for x in r), "key IP ranges")
        try:
            need(r == sorted(set(r)) and all(str(ipaddress.ip_network(x, strict=True)) == x for x in r), "canonical key IP ranges")
        except ValueError:
            raise Refused("canonical key IP ranges")
        return array(r, text)
    def entry(e):
        out = cmap(e, [("account", account), ("permissions", permissions), ("ip_ranges", ranges), ("state", lambda x: text(x, ["created", "revoked"]))], "key")
        need("withdraw" not in e["permissions"] or bool(e["ip_ranges"]), "withdraw permission requires an IP range")
        return out
    def operations(ops):
        need(isinstance(ops, list) and all(isinstance(x, list) and len(x) == 2 for x in ops), "creation operations")
        need(ops == sorted(ops) and all(ops[i] != ops[i-1] for i in range(1, len(ops))), "creation operations sorted and unique")
        return array(ops, lambda x: head(4, 2) + account(x[0]) + hexbytes(x[1], 16, "operation id"))
    return cmap(v, [("entries", lambda x: pairs(x, [lambda k: hexbytes(k, 16, "key id")], entry, "keys")), ("creation_operations", operations)], "keys")


def snapshot(v):
    PILOT_RULES["on"] = isinstance(v, dict) and isinstance(v.get("pilot"), dict)
    fields = [
            ("format", fixed(VERSION, "format")),
            ("position", position),
            ("hash", lambda h: hexbytes(h, 32, "hash")),
            ("rule_version", fixed((1, 2), "rule_version")),
            ("record_format", fixed(2, "record_format")),
            ("assets", assets),
            ("rails", rails),
            ("operators", operators),
            ("limits", limits),
            ("markets", lambda m: null_or(m, markets)),
            ("markets_next", lambda m: null_or(m, markets)),
            ("terms", terms),
            ("book", book),
            ("custody", lambda x: custody(x, "pilot" in v)),
            ("keys", keys),
            ("confirmed", confirmed),
        ]
    if "pilot" in v:
        fields.append(("pilot", pilot))
    return cmap(v, fields, "snapshot")


def consistent(state):
    bk = state["book"]
    eng = bk["engine"]
    known = {k for k, _ in bk["batches"]}
    referenced = kept_batches(eng) if VERSIONS[VERSION]["prune"] else named_batches(eng)
    sealed = eng["sealed"]
    for b in referenced:
        need(b in known, f"batch {b} has no batches entry")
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


def network_of(r):
    return r.split("/", 1)[1]


def asset_of(r):
    return r.split("/", 1)[0]


def fee_coin(r):
    return NETWORKS.fee_coin(network_of(r))


def pilot_consistent(state):
    p, c = state["pilot"], state["custody"]
    known = {r["rail"] for r in state["rails"]}
    at = state["position"]["seq"]
    need([r for r, _ in p["rail_flags"]] == sorted(known), "rail flags: one entry for each rail")
    need([x[:3] for x in p["house_records"]] == c["house_addresses"], "house records: exactly the house addresses")
    enrolled = {a for _, a in p["enrolled"]}
    actors = [a for a, _, _ in c["addresses"]] + [w["account"] for _, w in c["withdrawals"]]
    actors += [d["account"] for _, d in c["dispositions"] if d["kind"] == "credited"]
    actors += [o["account"] for _, o in state["book"]["engine"]["live"]]
    need(all(a in enrolled for a in actors), "enrolled: an acting account is not enrolled")
    tokens = snapshot_tokens(state)
    eth_houses = set()
    for r, a, asset_id, pos in p["house_records"]:
        need(asset_of(r) == asset_id, "house records: asset differs from rail")
        mainnet_address(r, a, tokens)
        need(pos["seq"] <= at, "house records: position after snapshot")
        if NETWORKS.is_ethereum(network_of(r)):
            eth_houses.add((network_of(r), a))
    need(len({n for n, _ in eth_houses}) == len(eth_houses), "house records: Ethereum network has more than one house address")
    own = {(network_of(r), a) for _, r, a in c["addresses"]} | {(network_of(r), a) for r, a, _ in c["house_addresses"]}
    for _, r, a in c["addresses"]:
        mainnet_address(r, a, tokens)
    for r, a, w in p["owner_wallets"]:
        need(r in known and asset_of(r) in USER_ASSETS, "owner_wallets: unknown or non-user rail")
        mainnet_address(r, a, tokens)
        need(w["active_at"] >= w["added_time"] + 86400 * 1000000, "owner_wallets: activation delay under 24 hours")
        need((w["state"] == "suspended") == (w["recovery"] is not None), "owner_wallets: recovery exactly when suspended")
        need(w["state"] == "removed" or (network_of(r), a) not in own, "owner_wallets: active inventory overlaps our addresses")
        events = w["events"]
        need(all(e["position"]["seq"] <= at for e in events), "owner_wallets: signed position after snapshot")
        present = False
        for e in events:
            if e["kind"] == "added":
                need(not present, "owner_wallets: add without a removal")
                present = True
            elif e["kind"] == "removed":
                need(present, "owner_wallets: removal without an add")
                present = False
            else:
                need(present, "owner_wallets: confirmation without an add")
        need(present == (w["state"] != "removed"), "owner_wallets: state disagrees with signed events")
    withdrawals = dict(c["withdrawals"])
    house = dict(p["house_operations"]) if PILOT_RULES["on"] else {}
    operations = {**withdrawals, **house}
    senders = {network_of(r): a for r, a, _, _ in p["house_records"] if NETWORKS.is_ethereum(network_of(r))}
    def sender(i, w):
        return w["address"] if i in house and w["kind"] == "sweep" else senders.get(network_of(w["rail"]))
    if PILOT_RULES["on"]:
        house_operations_consistent(state, house, tokens)
        executions_consistent(p, operations)
    auths = {}
    reservations = {}
    for wid, n, a in p["authorizations"]:
        need(wid in operations, "authorizations: unknown withdrawal")
        w = operations[wid]
        need(not a["live"] or w["state"] not in ("completed", "failed", "cancelled"), "authorizations: ended withdrawal has a live attempt")
        need(a["position"]["seq"] > wid and a["position"]["seq"] <= at, "authorizations: position outside withdrawal and snapshot")
        need(p["highest_fence"] is not None and a["fence"] <= p["highest_fence"], "authorizations: fence exceeds highest fence")
        mainnet_address(w["rail"], a["destination"], tokens)
        bitcoin = NETWORKS.is_bitcoin(network_of(w["rail"]))
        need(isinstance(a["inputs_or_nonce"], list) if bitcoin else type(a["inputs_or_nonce"]) is int, "authorizations: inputs or nonce does not match network")
        if not bitcoin:
            need(bool(eth_houses), "authorizations: Ethereum house address missing")
        if wid in house and a["kind"] == "cancel":
            need(a["amount"] == 0 and a["destination"] == sender(wid, w), "authorizations: a house operation's cancel must pay zero to its sender")
        elif wid in house:
            to = senders.get(network_of(w["rail"])) if w["kind"] == "sweep" else w["address"]
            need(a["amount"] == w["amount"] and a["destination"] == to, "authorizations: a house operation's send or bump pays other than its house or its destination")
        elif a["kind"] == "cancel":
            need(a["amount"] == 0 and [w["rail"], a["destination"], asset_of(w["rail"])] in c["house_addresses"], "authorizations: cancel must pay zero to a house address")
        else:
            need(a["amount"] == w["amount"] and a["destination"] == w["to"], "authorizations: send or bump terms differ from withdrawal")
        auths.setdefault(wid, {})[n] = a
        if a["live"] and w["state"] not in ("completed", "failed", "cancelled"):
            resources = [(None, (x["txid"], x["vout"])) for x in a["inputs_or_nonce"]] if bitcoin else [(sender(wid, w), a["inputs_or_nonce"])]
            for resource in resources:
                key = (network_of(w["rail"]), resource)
                need(key not in reservations or reservations[key] == wid, "authorizations: live resource reserved by another withdrawal")
                reservations[key] = wid
    for wid, entries in auths.items():
        need(list(entries) == list(range(1, len(entries) + 1)), "authorizations: attempt numbers are not contiguous")
        need(entries[1]["kind"] == "send", "authorizations: first attempt is not send")
        positions = [a["position"]["seq"] for a in entries.values()]
        need(positions == sorted(set(positions)), "authorizations: positions not rising")
        fences = [a["fence"] for a in entries.values()]
        need(fences == sorted(fences), "authorizations: fence fell")
        if NETWORKS.is_bitcoin(network_of(operations[wid]["rail"])):
            earlier = []
            for a in entries.values():
                outpoints = {(x["txid"], x["vout"]) for x in a["inputs_or_nonce"]}
                need(all(outpoints & other for other in earlier), "authorizations: Bitcoin attempt does not conflict with earlier attempt")
                earlier.append(outpoints)
        if operations[wid]["state"] == "cancelled":
            need(False, "authorizations: cancelled withdrawal has an authorization")
    all_auths = sorted((a["position"]["seq"], a["fence"]) for _, _, a in p["authorizations"])
    need(bool(all_auths) == (p["highest_fence"] is not None), "highest fence: null exactly before the first fenced record")
    need(len({x[0] for x in all_auths}) == len(all_auths) and [x[1] for x in all_auths] == sorted(x[1] for x in all_auths), "authorizations: positions or fences not ordered globally")
    for wid, w in c["withdrawals"] + sorted(house.items()):
        prepared = dict(w["attempts"])
        for n, a in prepared.items():
            need(n in auths.get(wid, {}) and a["kind"] == auths[wid][n]["kind"], "prepared attempts: no matching authorization and kind")
        if w["state"] == "requested":
            need(not prepared, "prepared attempts: requested has a prepared attempt")
        if w["state"] not in ("completed", "failed", "cancelled"):
            dead_nonces = set()
            if NETWORKS.is_ethereum(network_of(w["rail"])):
                for r in w["resolutions"]:
                    need(r["attempt"] in auths.get(wid, {}), "resolutions: attempt has no authorization")
                    if r["outcome"] == "not_paid" and r["ended_at"] is None:
                        dead_nonces.add(auths[wid][r["attempt"]]["inputs_or_nonce"])
                for xid, n, _, x in p["executions"] if PILOT_RULES["on"] else []:
                    if xid == wid and x["live"]:
                        need(n in auths.get(wid, {}), "executions: attempt has no authorization")
                        dead_nonces.add(auths[wid][n]["inputs_or_nonce"])
            for a in auths.get(wid, {}).values():
                expected = NETWORKS.is_bitcoin(network_of(w["rail"])) or a["inputs_or_nonce"] not in dead_nonces
                need(a["live"] == expected, "authorizations: live flag differs from live resolutions")
    if PILOT_RULES["on"]:
        indices_consistent(state)
        sender_nonces_consistent(p, operations, auths, sender)
    deposit_day_consistent(state)
    kill_switches_consistent(state)


def house_operations_consistent(state, house, tokens):
    c = state["custody"]
    at = state["position"]["seq"]
    known = {r["rail"] for r in state["rails"]}
    seats = {(network_of(r), a) for _, r, a in c["addresses"]}
    clients = [o["client_id"] for o in house.values()]
    need(len(clients) == len(set(clients)), "house operations: a client_id repeated")
    for i, o in sorted(house.items()):
        need(i not in dict(c["withdrawals"]), "house operations: an id is also a withdrawal's")
        need(i <= at, f"house operation {i} is after the snapshot's position {at}")
        if o["kind"] == "top_up":
            swept = house.get(o["sweep"])
            need(swept is not None and swept["kind"] == "sweep" and o["sweep"] < i and network_of(swept["rail"]) == network_of(o["rail"]), "house operation: a top-up's sweep is not a lower sweep on its network")
        need(o["rail"] in known, f"rail {o['rail']} is not one of the snapshot's rails")
        mainnet_address(o["rail"], o["address"], tokens)
        need((network_of(o["rail"]), o["address"]) in seats, "house operation: address is not a seat address of its network")


def executions_consistent(p, operations):
    live = set()
    for xid, n, _, x in p["executions"]:
        need(xid in operations, "executions: an execution names no operation the snapshot holds")
        w = operations[xid]
        need(NETWORKS.is_ethereum(network_of(w["rail"])), "executions: an execution of an operation off Ethereum")
        a = dict(w["attempts"]).get(n)
        need(a is not None and a["kind"] in ("send", "bump") and a["txid"] == x["txid"], "executions: an execution names no prepared send or bump of its operation")
        need(x["network_fee"] <= a["network_fee"], "executions: an execution's network_fee is above its attempt's prepared network_fee")
        need(x["live"] or not x["untouched"], "executions: an ended execution cannot be untouched")
        if x["live"]:
            booked = [e for e in w["completions"] + w["paid_twice"] if e["attempt"] == n and e["live"]] + [r for r in w["resolutions"] if r["attempt"] == n and r["ended_at"] is None]
            need(not booked and (xid, n) not in live, "executions: a live execution of an attempt with a live outcome")
            live.add((xid, n))


def indices_consistent(state):
    p, c = state["pilot"], state["custody"]
    networks = sorted({network_of(r["rail"]) for r in state["rails"] if NETWORKS.is_ethereum(network_of(r["rail"]))})
    want = [[n, 1 + sum(1 for _, r, _ in c["addresses"] if network_of(r) == n)] for n in networks]
    need(p["indices"] == want, "indices: not one entry per Ethereum network of the rails, each one past its seat addresses")


def sender_nonces_consistent(p, operations, auths, sender):
    used = {}
    for i, w in sorted(operations.items()):
        if not NETWORKS.is_ethereum(network_of(w["rail"])):
            continue
        attempts = auths.get(i, {})
        named = [e["attempt"] for e in w["completions"] + w["paid_twice"] if e["live"]]
        named += [r["attempt"] for r in w["resolutions"] if r["ended_at"] is None]
        named += [n for xid, n, _, x in p["executions"] if xid == i and x["live"]]
        ours = {}
        for n, a in w["attempts"]:
            ours.setdefault(a["txid"], n)
        named += [ours[s["txid"]] for f in w["failures"] if f["live"] for e in f["proof"] for s in e["spenders"] if s["txid"] in ours]
        for n in named:
            if n in attempts:
                key = (network_of(w["rail"]), sender(i, w))
                used[key] = max(used.get(key, -1), attempts[n]["inputs_or_nonce"])
    want = [[network, address, nonce] for (network, address), nonce in sorted(used.items())]
    need(p["sender_nonces"] == want, "sender_nonces: not each sender's highest nonce consumed by a live final record")


def deposit_day_consistent(state):
    p = state["pilot"]
    need([a for a, _ in p["deposit_day"]] == ["BTC", "USDT"], "deposit_day: not exactly BTC and USDT, by asset")
    accounts = [e[0] for e in p["deposit_daily"]]
    need(all(a not in LEDGERS for a in accounts), "deposit_daily: an account is a ledger")
    need(all(e[3] > 0 for e in p["deposit_daily"]), "deposit_daily: a zero amount has no entry")
    need(all(a[2]["time"] <= a[2]["time_high"] for a in p["authorizations"]), "time_high: before its authorization's time")
    marks = [a[2]["time_high"] for a in p["authorizations"]] + [w["time_high"] for _, _, w in p["owner_wallets"]]
    need(all(m <= p["clock_high"] for m in marks), "time_high: above the journal's clock_high")
    for _, _, w in p["owner_wallets"]:
        need(w["time_high"] >= w["added_time"], "owner_wallets: time_high before its added_time")
        need(w["state"] != "pending" or w["time_high"] < w["active_at"], "owner_wallets: a pending wallet's time_high reaches its active_at")
        need(w["state"] != "active" or w["time_high"] >= w["active_at"], "owner_wallets: an active wallet's time_high is before its active_at")


def custody_consistent(state):
    c = state["custody"]
    names = sorted(r["rail"] for r in state["rails"])
    need("pilot" in state or not any(r in MAINNET_RAILS for r in names), "pilot: present exactly for mainnet rails")
    need("pilot" not in state or all(r in MAINNET_RAILS for r in names) or any(names == sorted(s) for s in REHEARSAL_SETS), "pilot: only on mainnet or rehearsal rails")
    is_mainnet = "pilot" in state
    if is_mainnet:
        pilot_consistent(state)
    for rail, _address, asset_id in c["house_addresses"]:
        need(asset_of(rail) == asset_id, "house addresses: asset differs from rail")
    eng = state["book"]["engine"]
    accounts = dict(eng["accounts"])
    for r in state["rails"]:
        need(r["minimum"] == MINIMUM[asset_of(r["rail"])], f"rails: {r['rail']} has minimum {r['minimum']}, not its asset's")
        need((r["token"] is not None) == (asset_of(r["rail"]) == "USDT"), f"rails: {r['rail']} names a token only if it is a USDT rail")
    tokens = [(network_of(r["rail"]), r["token"]) for r in state["rails"] if r["token"] is not None]
    need(len(tokens) == len(set(tokens)), "rails: two rails on one network share a token")
    known = {r["rail"] for r in state["rails"]}
    named = [k[1] for k in c["addresses"]] + [h[0] for h in c["house_addresses"]] + [w["rail"] for _, w in c["withdrawals"]] + [k[0] for k in c["cursors"]]
    for r in named:
        need(r in known, f"rail {r} is not one of the snapshot's rails")
    users = [k[0] for k in c["held"]] + [k[0] for k in c["debt"]] + [k[0] for k in c["daily"]] + [k[0] for k in c["addresses"]] + [k[0] for k in c["client_ids"]] + list(accounts)
    for a in users:
        need(a not in LEDGERS, f"account {a} is a ledger id outside ledgers")
    for (a, asset_id, _) in c["debt"]:
        funds = accounts.get(a, {}).get("funds", {})
        key = "btc_available" if asset_id == "BTC" else "usdt_available"
        need(funds.get(key, 0) == 0, f"account {a} has debt in {asset_id} but available in the engine")
    for (lid, value) in c["ledgers"]:
        if LEDGERS[lid][0] == "02":
            need(not value[0] or value[1] == 0, f"suspense {lid} is negative")
    need(c["fees"] == [], "fees: not empty, but every format-2 withdrawal fee is 0")
    want_paused = sorted(a for a, r in c["reconciled"] if r["difference"][0])
    need(c["paused"] == want_paused, f"paused {c['paused']} is not the assets with a negative difference {want_paused}")
    ids = sorted((w["account"], w["client_id"], i) for i, w in c["withdrawals"])
    need(sorted(tuple(x) for x in c["client_ids"]) == ids, "client_ids is not each withdrawal's account and client id")
    at = state["position"]["seq"]
    for i, _ in c["withdrawals"]:
        need(i < at, f"withdrawal {i} is not before the snapshot's position {at}")
    for a, r in c["reconciled"]:
        need(r["cut"]["seq"] <= at, f"the {a} cut is after the snapshot's position")
    for p in state["confirmed"].values():
        need(p is None or p["seq"] <= at, "a confirmed position is after the snapshot's position")
    holds = {}
    zr = PILOT_RULES["on"]
    house = dict(state["pilot"]["house_operations"]) if zr else {}
    executions = state["pilot"]["executions"] if zr else []
    for i, w in c["withdrawals"] + sorted(house.items()):
        if i not in house and w["state"] in ("requested", "sending", "in_flight", "ambiguous"):
            key = (w["account"], asset_of(w["rail"]))
            holds[key] = holds.get(key, 0) + w["amount"] + w["fee"]
        attempts = dict(w["attempts"]) if is_mainnet else {k + 1: a for k, a in enumerate(w["attempts"])}
        n = len(attempts)
        if w["state"] in ("requested", "cancelled"):
            need(n == 0, f"withdrawal {i} is {w['state']} with attempts")
        for b in w["broadcasts"]:
            need(b["attempt"] in attempts, f"withdrawal {i}: a broadcast names attempt {b['attempt']} it does not have")
        if is_mainnet:
            newest = {}
            for b in w["broadcasts"]:
                need(newest.get(b["attempt"]) != b["result"], f"withdrawal {i}: broadcast result did not change")
                newest[b["attempt"]] = b["result"]
            need(w["newest_broadcast"] == [[n, newest[n]] for n in sorted(newest)], f"withdrawal {i}: newest broadcast does not match broadcast history")
            for res in w["resolutions"]:
                n_ = res["attempt"]
                if res["before"] == "ambiguous" and res["outcome"] == "not_paid":
                    need(res["network_fee"] == 0, f"withdrawal {i}: a not_paid resolution of an ambiguous failure books a fee")
                elif zr:
                    need((NETWORKS.is_ethereum(network_of(w["rail"])) or res["before"] == "ambiguous") and n_ in attempts and attempts[n_]["kind"] in ("send", "bump"), f"withdrawal {i}: resolution requires a prepared Ethereum send or bump")
                    if res["gas"] is None:
                        need(res["network_fee"] == attempts[n_]["network_fee"], f"withdrawal {i}: resolution fee differs from prepared attempt")
                    else:
                        need(res["network_fee"] == gas_fee(res["gas"]) and res["network_fee"] <= attempts[n_]["network_fee"], f"withdrawal {i}: a resolution's network fee is not its gas product within its attempt's bound")
                else:
                    need((w["rail"] == "USDT/ethereum" or res["before"] == "ambiguous") and n_ in attempts and attempts[n_]["kind"] in ("send", "bump"), f"withdrawal {i}: resolution requires a prepared Ethereum send or bump")
                    need(res["network_fee"] == attempts[n_]["network_fee"], f"withdrawal {i}: resolution fee differs from prepared attempt")
                start = res["started_at"]["seq"]
                end = None if res["ended_at"] is None else res["ended_at"]["seq"]
                need(i < start <= at and (end is None or start < end <= at), f"withdrawal {i}: resolution positions outside snapshot or out of order")
                need(end is None or not res["untouched"], f"withdrawal {i}: ended resolution cannot be untouched")
                matches = [e for e in w["completions"] if e["attempt"] == n_ and e["occurrence"] == res["occurrence"]]
                if res["outcome"] == "paid":
                    need(len(matches) == 1 and matches[0]["block"] == res["block"] and matches[0]["live"] == (end is None), f"withdrawal {i}: paid resolution must match its completion")
                else:
                    need(not matches, f"withdrawal {i}: not-paid resolution overlaps a completion")
                if end is None:
                    need(not any(e["attempt"] == n_ and e["live"] for e in w["paid_twice"]), f"withdrawal {i}: live resolution overlaps a live paid-twice record")
                    need(not any(e["attempt"] == n_ and e["live"] and e["occurrence"] != res["occurrence"] for e in w["completions"]), f"withdrawal {i}: live resolution overlaps another live completion")
            for n_ in attempts:
                live_res = [r for r in w["resolutions"] if r["attempt"] == n_ and r["ended_at"] is None]
                need(len(live_res) <= 1, f"withdrawal {i}: multiple live resolutions for an attempt")
        for e in w["completions"] + w["paid_twice"]:
            need(e["attempt"] in attempts, f"withdrawal {i}: a settlement names attempt {e['attempt']} it does not have")
            a = attempts[e["attempt"]]
            if zr and e["gas"] is not None:
                need(a["txid"] == e["txid"] and e["network_fee"] == gas_fee(e["gas"]) and e["network_fee"] <= a["network_fee"], f"withdrawal {i}: a settlement's txid is not its attempt's, or its network fee not its gas product within the attempt's bound")
            else:
                need(a["txid"] == e["txid"] and a["network_fee"] == e["network_fee"], f"withdrawal {i}: a settlement's txid or network fee is not its attempt's")
        if n and not is_mainnet:
            need(attempts[1]["kind"] == "send", f"withdrawal {i}: its first attempt is not a send")
        if w["state"] == "sending":
            need(n and not attempts[max(attempts)]["sent"], f"withdrawal {i}: sending, but its newest attempt is sent")
        for e in w["completions"] + w["paid_twice"]:
            need(attempts[e["attempt"]]["kind"] in ("send", "bump"), f"withdrawal {i}: a cancel attempt is settled")
        per_attempt = {}
        for e in w["completions"] + w["paid_twice"]:
            per_attempt.setdefault(e["attempt"], []).append(e["occurrence"])
        if is_mainnet:
            for res in w["resolutions"]:
                if res["outcome"] == "not_paid":
                    per_attempt.setdefault(res["attempt"], []).append(res["occurrence"])
            for xid, n, occ, _ in executions:
                if xid == i:
                    per_attempt.setdefault(n, []).append(occ)
        for n_, occ in per_attempt.items():
            if not is_mainnet:
                need(sorted(occ) == list(range(1, len(occ) + 1)), f"withdrawal {i}: attempt {n_}'s occurrences are not 1 to {len(occ)}")
            else:
                need(sorted(occ) == list(range(1, len(occ) + 1)), f"withdrawal {i}: attempt {n_} settlement and resolution occurrences not contiguous")
        need([e["occurrence"] for e in w["failures"]] == list(range(1, len(w["failures"]) + 1)), f"withdrawal {i}: failure occurrences are not 1 to n")
        live_c = [e for e in w["completions"] if e["live"]]
        need(len(live_c) == (1 if w["state"] == "completed" else 0), f"withdrawal {i}: {len(live_c)} live completions in {w['state']}")
        live_p = [e["attempt"] for e in w["paid_twice"] if e["live"]]
        need(len(live_p) == len(set(live_p)) and all(not live_c or a != live_c[0]["attempt"] for a in live_p), f"withdrawal {i}: a live paid-twice record on the completed attempt, or two on one attempt")
        need(not live_p or w["state"] == "completed", f"withdrawal {i}: a live paid-twice record outside completed")
        need(i in house or w["fee"] == 0, f"withdrawal {i}: a fee other than 0 (format 2)")
        live_f = [e for e in w["failures"] if e["live"]]
        need(len(live_f) == (1 if w["state"] in ("failed", "ambiguous") else 0), f"withdrawal {i}: {len(live_f)} live failures in {w['state']}")
        sends = [k for k, a in attempts.items() if a["kind"] in ("send", "bump")]
        if is_mainnet:
            sends = [k for wid, k, a in state["pilot"]["authorizations"] if wid == i and a["kind"] in ("send", "bump")]
        ours = {a["txid"]: a["network_fee"] for a in attempts.values()}
        lengths = [len(e["proof"]) for e in w["failures"]]
        if not is_mainnet:
            need(lengths == sorted(lengths), f"withdrawal {i}: a later failure's proof names fewer attempts than an earlier one's")
        for e in w["failures"]:
            named = [p["attempt"] for p in e["proof"]]
            if is_mainnet:
                need(all(n in sends for n in named), f"withdrawal {i}: a failure's proof names an unauthorized send or bump")
            elif e["live"]:
                need(named == sends, f"withdrawal {i}: the live failure's proof does not name every send and bump")
            else:
                need(named == sends[: len(named)], f"withdrawal {i}: a reversed failure's proof is not the send and bump attempts of its time")
            spent = {s["txid"] for p in e["proof"] for s in p["spenders"]}
            possible_fee = sum(ours[x] for x in spent if x in ours)
            if zr and NETWORKS.is_ethereum(network_of(w["rail"])):
                gases = {}
                for p in e["proof"]:
                    for s in p["spenders"]:
                        need(gases.setdefault(s["txid"], s["gas"]) == s["gas"], f"withdrawal {i}: a spender's gas differs between its proof entries")
                        need(s["gas"] is None or (s["txid"] in ours and gas_fee(s["gas"]) <= ours[s["txid"]]), f"withdrawal {i}: a spender's gas names none of our prepared attempts, or exceeds its bound")
                need(e["network_fee"] == sum(gas_fee(g) for g in gases.values() if g is not None), f"withdrawal {i}: a failure's network fee is not its spenders' distinct gas")
            elif is_mainnet:
                need(e["network_fee"] <= possible_fee, f"withdrawal {i}: a failure's network fee exceeds its spenders' prepared fees")
            else:
                need(e["network_fee"] == possible_fee, f"withdrawal {i}: a failure's network fee is not its spenders' prepared fees")
    need({(a, s): v for a, s, v in c["held"]} == holds, "held is not the open withdrawals' amount plus fee per account and asset")
    for name, d in c["dispositions"]:
        ident = identity_of(name)
        if is_mainnet:
            need(d["rail"] in known and network_of(d["rail"]) == ident["network"], "disposition: rail does not match identity network")
            need((d["origin"] is None) == (d["inventory_origin"] is None), "disposition: origin verdict must accompany origin")
            if d["origin"] is not None:
                need(d["kind"] in ("credited", "suspense"), "disposition: origin only for credit or suspense")
                need(NETWORKS.is_bitcoin(network_of(d["rail"])) or len(d["origin"]) == 1 and d["origin"][0] is not None, "disposition: Ethereum origin must be one address")
                need(None not in d["origin"] or not d["inventory_origin"], "disposition: null origin cannot be inventory")
            if d["kind"] in ("credited", "suspense"):
                need(d["origin"] is not None, "disposition: credit or suspense missing origin")
            if d["kind"] == "credited":
                need(d["reason"] is None and d["inventory_origin"], "disposition: credited requires inventory origin and no reason")
            elif d["kind"] == "suspense":
                need(d["reason"] in ("below_minimum", "over_limit", "unknown_origin", "rail_stopped", "unassigned_address", "wrong_asset"), "disposition: suspense reason")
                if d["reason"] in ("over_limit", "rail_stopped"):
                    need(d["inventory_origin"], "disposition: over-limit or rail-stopped requires inventory origin")
                if d["reason"] == "unknown_origin":
                    need(not d["inventory_origin"], "disposition: unknown origin cannot be inventory")
                need(d["credited_to"] is None or d["reason"] in ("over_limit", "rail_stopped") and d["inventory_origin"], "disposition: suspense origin is not creditable")
            elif d["kind"] == "quarantined":
                need(d["reason"] in ("over_ceiling", "over_flow"), "disposition: quarantine reason")
            else:
                need(d["reason"] is None, "disposition: reason only for suspense or quarantine")
        need(d["kind"] in ("foreign", "quarantined") or int(ident["amount"]) <= AMOUNT, "a disposition of our asset, live or not, is at most 2^126; only a foreign or quarantined one may claim up to 2^256 - 1")
        if d["kind"] == "credited":
            need(d["account"] is not None and d["account"] not in LEDGERS and d["asset"] in USER_ASSETS, "a credited disposition names its user and a user asset")
        elif d["kind"] == "suspense":
            need(d["asset"] is not None and d["account"] == ledger_id("02", d["asset"]), "a suspense disposition names its asset's suspense")
        elif d["kind"] == "house":
            need(d["asset"] is not None and d["account"] == ledger_id("01", d["asset"]), "a house disposition names its asset's house")
        elif d["kind"] == "quarantined":
            need(d["account"] is None and d["asset"] is not None, "a quarantined disposition names its asset and no account")
        else:
            need(d["account"] is None and d["asset"] is None, "a foreign disposition names no account or asset")
        need(d["credited_to"] is None or d["kind"] == "suspense", "credited_to is set only for a suspense entry")
    for a in ASSET_IDS:
        u = 0
        for acct, st in eng["accounts"]:
            f = st["funds"]
            if a == "BTC":
                u += f["btc_available"] + f["btc_reserved"]
            elif a == "USDT":
                u += f["usdt_available"] + f["usdt_reserved"]
        u += sum(v for _, s, v in c["held"] if s == a) - sum(v for _, s, v in c["debt"] if s == a)
        ledgers = sum(signed_value(v) for lid, v in c["ledgers"] if LEDGERS[lid][1] == a)
        fees = dict(c["fees"]).get(a, 0) + (eng["fee_account"] if a == "USDT" else 0)
        base = dict(c["baseline"]).get(a, 0)
        adjusted = signed_value(dict(c["adjusted"]).get(a, [False, 0]))
        inflow = sum(int(identity_of(name)["amount"]) for name, d in c["dispositions"] if d["live"] and d["kind"] not in ("foreign", "quarantined") and d["asset"] == a)
        outflow = 0
        for i, w in c["withdrawals"] + sorted(house.items()):
            for e in w["completions"] + w["paid_twice"]:
                if e["live"]:
                    outflow += w["amount"] if asset_of(w["rail"]) == a and i not in house else 0
                    outflow += e["network_fee"] if fee_coin(w["rail"]) == a else 0
            for e in w["failures"]:
                if e["live"] and w["state"] != "ambiguous" and fee_coin(w["rail"]) == a:
                    outflow += e["network_fee"]
            if is_mainnet and fee_coin(w["rail"]) == a:
                outflow += sum(r["network_fee"] for r in w["resolutions"] if r["outcome"] == "not_paid" and r["ended_at"] is None)
        operations = {**dict(c["withdrawals"]), **house}
        outflow += sum(x["network_fee"] for xid, _, _, x in executions if x["live"] and fee_coin(operations[xid]["rail"]) == a)
        need(u + ledgers + fees == base + inflow - outflow + adjusted, f"{a}: U + S + H + F = {u + ledgers + fees} is not B + I - O + J = {base + inflow - outflow + adjusted}")
        covered = base + inflow + outflow + abs(adjusted)
        need(dict(c["flow"]).get(a, 0) >= covered, f"{a}: flow {dict(c['flow']).get(a, 0)} is below B + I + O + |J| = {covered}, which it counts at least")


def main():
    state_path = Path(sys.argv[1]) if len(sys.argv) > 1 else STATE
    out_path = Path(sys.argv[2]) if len(sys.argv) > 2 else OUT
    state = json.loads(state_path.read_text())
    try:
        data = snapshot(state)
        consistent(state)
        custody_consistent(state)
        limits_consistent(state)
        markets_consistent(state)
    except Refused as e:
        print(f"FAIL: {e}")
        return 1
    digest = hashlib.sha256(data).hexdigest()
    out_path.write_text(f"{data.hex()}\nsha256 {digest}\n")
    print(f"PASS: {len(data)} bytes, sha256 {digest}, written to {out_path.name}")
    return 0
