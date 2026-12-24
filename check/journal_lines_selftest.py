import base64
import copy
import datetime
import contextlib
import functools
import hashlib
import io
import json
import subprocess
import sys
import tempfile
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHECK = HERE / "journal_lines.py"
TESTS = HERE.parent / "crates" / "fbx-journal" / "tests"
LINES = TESTS / "record_lines.json"
LINES_FORMAT_2 = TESTS / "record_lines_format2.json"
LINES_MAINNET = TESTS / "record_lines_mainnet.json"
LINES_FAUCET = TESTS / "record_lines_faucet.json"
RFC_8032 = [
    (
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
        "",
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    ),
    (
        "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
        "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
        "72",
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    ),
]


CARRIED = "ff3a00000000000000000000000000aa"


def carried_account_problems():
    sys.path.insert(0, str(HERE))
    import journal_lines as jl
    found = []
    balance = {"account": CARRIED, "body": {"asset": "BTC", "available": "10000", "book": None, "held": "0", "reserved": "0"}}
    checks, typed = jl.balance_checks(balance, 2)
    if not typed or not all(checks.values()):
        found.append(f"a format-2 BTC balance of a format-1 account starting ff is refused: {checks}")
    if not all(jl.account_opened_checks({"account": CARRIED}, 1).values()):
        found.append("a format-1 account_opened starting ff is refused")
    if all(jl.account_opened_checks({"account": CARRIED}, 2).values()):
        found.append("a format-2 account_opened starting ff is taken")
    return found


def amount_bound_problems():
    sys.path.insert(0, str(HERE))
    import journal_lines as jl
    found = []
    top, past = str(2**126), str(2**126 + 1)
    for available, held, want in [(top, "0", True), (past, "0", False), ("-" + top, "0", True), ("-" + past, "0", False), ("0", top, True), ("0", past, False)]:
        balance = {"account": "00" * 16, "body": {"asset": "USDT", "available": available, "book": None, "held": held, "reserved": "0"}}
        checks, typed = jl.balance_checks(balance, 2)
        if (typed and all(checks.values())) != want:
            found.append(f"a format-2 balance with available {available} and held {held} is {'refused' if want else 'taken'}")
    for amount, want in [(str(2**256 - 1), True), (str(2**256), False)]:
        identity = {"amount": amount, "k": 0, "network": "ethereum-anvil", "to": "0x70997970C51812dc3A010C7d01b50e0d17dc79C8", "token": None, "txid": "ab" * 32}
        taken = "identity amount is not a decimal string" not in jl.identity_problems(identity, None)
        if taken != want:
            found.append(f"an identity amount of {amount} is {'refused' if want else 'taken'}")
    return found


def gross_flow_problems():
    sys.path.insert(0, str(HERE))
    import journal_lines as jl
    found = []
    r = jl.Replay()
    checks = {}
    r.flow["USDT"] = 2**126
    r.flowed(checks, "USDT", 1, False)
    r.flowed(checks, "ETH", 1, False)
    if all(checks.values()):
        found.append("a USDT fact past 2^126 is taken when its fee coin's fact fits")
    r = jl.Replay()
    r.total = lambda a: 2**125 + 1 if a == "USDT" else 0
    checks = {}
    try:
        r.upgrade(checks, 0)
        if all(checks.values()):
            found.append("an upgrade whose B is past 2^125 is taken")
    except TypeError as e:
        found.append(f"an upgrade is not checked: {e}")
    return found


def canonical(v):
    return json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def rechain(lines, start):
    records = [json.loads(item["line"]) for item in lines]
    out = [dict(item) for item in lines]
    for i in range(start, len(records)):
        r = records[i]
        if i > 0 and r["kind"] not in ("launch", "format_upgrade", "region_loss_recovery") and r["seq"] > 1:
            r["prev"] = out[i - 1]["hash"]
        line = canonical(r)
        out[i] = {"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()}
    return out


def first(lines, kind, nth=0):
    found = [i for i, item in enumerate(lines) if json.loads(item["line"])["kind"] == kind]
    return found[nth]


def plant(doc, journal, kind, change, nth=0):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][journal]["lines"]
    i = first(lines, kind, nth)
    record = json.loads(lines[i]["line"])
    change(record)
    lines[i] = {"line": canonical(record), "hash": ""}
    doc["journals"][journal]["lines"] = rechain(lines, i)
    return doc


def setter(path, value):
    def change(record):
        target = record
        for key in path[:-1]:
            target = target[key]
        target[path[-1]] = value
    return change


def deleter(path):
    def change(record):
        target = record
        for key in path[:-1]:
            target = target[key]
        del target[path[-1]]
    return change


def body(**fields):
    def change(record):
        record["body"].update(fields)
    return change


def skipping(doc):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][0]["lines"]
    s = first(lines, "seal")
    records = [json.loads(item["line"]) for item in lines]
    seal, outcome, confirmation = records[s], records[s + 1], records[s + 2]
    early_seal = copy.deepcopy(seal)
    early_outcome = copy.deepcopy(outcome)
    early_outcome["seq"] = seal["seq"] + 1
    for r in (seal, outcome, confirmation):
        r["seq"] += 2
    outcome["body"]["batch_seq"] = seal["seq"]
    gen = seal["gen"]
    confirmation["body"]["segment"] = f"{gen}/{seal['seq']:020d}"
    confirmation["body"]["last"] = {"gen": gen, "seq": outcome["seq"]}
    records[s:] = [early_seal, early_outcome, seal, outcome, confirmation]
    lines[s:] = [{"line": canonical(r), "hash": ""} for r in records[s:]]
    doc["journals"][0]["lines"] = rechain(lines, s)
    return doc


def ed25519_problems():
    sys.path.insert(0, str(HERE))
    import ed25519_rfc8032 as ed
    found = []
    for n, (secret, public, message, signature) in enumerate(RFC_8032, 1):
        s, m, sig = bytes.fromhex(secret), bytes.fromhex(message), bytes.fromhex(signature)
        if ed.secret_to_public(s).hex() != public:
            found.append(f"RFC 8032 test {n}: the public key")
        if ed.sign(s, m) != sig:
            found.append(f"RFC 8032 test {n}: the signature")
        if not ed.verify(bytes.fromhex(public), m, sig):
            found.append(f"RFC 8032 test {n}: the signature does not verify")
        if ed.verify(bytes.fromhex(public), m + b"x", sig):
            found.append(f"RFC 8032 test {n}: a changed message verifies")
    return found


def insert_after(doc, index, records):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][0]["lines"]
    old = [json.loads(item["line"]) for item in lines]
    shift = len(records)
    pivot = old[index]["seq"]
    moved = lambda s: s + shift if s > pivot else s
    for r in old[index + 1:]:
        r["seq"] += shift
        b = r["body"]
        if r["kind"] == "outcome":
            b["batch_seq"] = moved(b["batch_seq"])
        if r["kind"] == "segment_confirmed":
            g, s = b["segment"].split("/")
            b["segment"] = f"{g}/{moved(int(s)):020d}"
            b["last"]["seq"] = moved(b["last"]["seq"])
    for n, r in enumerate(records, 1):
        r["seq"] = pivot + n
    lines = [dict(i) for i in lines[: index + 1]] + [{"line": canonical(r), "hash": ""} for r in records + old[index + 1 :]]
    doc["journals"][0]["lines"] = rechain(lines, index + 1)
    return doc


def record_like(doc, kind, nth=0):
    lines = doc["journals"][0]["lines"]
    return json.loads(lines[first(lines, kind, nth)]["line"])


def signed_adjustment(doc, body):
    sys.path.insert(0, str(HERE))
    import ed25519_rfc8032 as ed
    secrets = [bytes.fromhex(s) for s in doc["operator_secrets"]]
    message = b"fbx-house-adjusted-v1" + canonical(body).encode()
    keys = sorted((ed.secret_to_public(s).hex(), s) for s in secrets)
    return dict(body, operators=[{"operator": k, "signature": ed.sign(s, message).hex()} for k, s in keys])


def in_past_2_126(r, identity):
    b = r["body"]
    entry = dict(identity, amount=str(2**126 + 1))
    outs = sum(int(o["amount"]) for o in b["final_unjournaled_out"])
    holdings = 2**126
    difference = holdings + outs - (2**126 + 1) - int(b["owed"])
    b.update(final_unjournaled_in=[entry], holdings=str(holdings), difference=str(difference))


def negative_eth_owed(doc):
    lines = doc["journals"][0]["lines"]
    end = len(lines) - 1
    tail = json.loads(lines[end]["line"])
    records = [json.loads(i["line"]) for i in lines]
    rails = next(r["body"]["rails"] for r in records if r["kind"] == "format_upgrade")
    latest = {}
    for r in records:
        if r["kind"] == "balance" and r["body"]["asset"] == "ETH":
            latest[r["account"]] = r["body"]
    total = sum(int(b["available"]) + int(b["held"]) + int(b["reserved"]) for b in latest.values())
    house = "ff010000000000000000000000455448"
    held = latest.get(house, {"asset": "ETH", "available": "0", "book": None, "held": "0", "reserved": "0"})
    loss = -(total + 5)
    body = signed_adjustment(doc, {"amount": str(loss), "asset": "ETH", "evidence": "gas paid before the house was funded", "nonce": "6c" * 16, "reason": "loss"})
    adjusted = {"account": house, "body": body, "fmt": 2, "gen": tail["gen"], "kind": "house_adjusted", "prev": "", "time": tail["time"]}
    balance = {"account": house, "body": dict(held, available=str(int(held["available"]) + loss)), "fmt": 2, "gen": tail["gen"], "kind": "balance", "prev": "", "time": tail["time"]}
    heights = [{"block": {"hash": "e" * 64, "height": 400}, "rail": r["rail"]} for r in sorted(rails, key=lambda r: r["rail"]) if r["rail"].startswith("ETH/")]
    recon = {"account": None, "body": {"asset": "ETH", "cut": {"gen": tail["gen"], "seq": tail["seq"] + 2}, "difference": "5", "final_unjournaled_in": [], "final_unjournaled_out": [], "foreign": [], "heights": heights, "holdings": "0", "owed": "-5"}, "fmt": 2, "gen": tail["gen"], "kind": "reconciliation", "prev": "", "time": tail["time"]}
    return insert_after(doc, end, [adjusted, balance, recon])


def partial_repayment(doc):
    lines = doc["journals"][0]["lines"]
    removal = first(lines, "deposit_removed", 1)
    credit = record_like(doc, "deposit_credited", 1)
    base = json.loads(lines[removal + 1]["line"])
    again = dict(credit, body=dict(credit["body"], identity=dict(credit["body"]["identity"], amount="20000", txid="ab" * 32)))
    balance = dict(base, body=dict(base["body"], available="-30000"))
    return insert_after(doc, removal + 1, [again, balance])


def house_below_zero_then_cursor(doc):
    lines = doc["journals"][0]["lines"]
    end = len(lines) - 1
    tail = json.loads(lines[end]["line"])
    house = "ff010000000000000000000000425443"
    held = [json.loads(i["line"]) for i in lines if json.loads(i["line"])["kind"] == "balance" and json.loads(i["line"])["account"] == house][-1]
    loss = -(int(held["body"]["available"]) + 1)
    body = signed_adjustment(doc, {"amount": str(loss), "asset": "BTC", "evidence": "a booked loss", "nonce": "c" * 32, "reason": "loss"})
    adjusted = {"account": house, "body": body, "fmt": 2, "gen": tail["gen"], "kind": "house_adjusted", "prev": "", "time": tail["time"]}
    balance = {"account": house, "body": dict(held["body"], available="-1"), "fmt": 2, "gen": tail["gen"], "kind": "balance", "prev": "", "time": tail["time"]}
    cursor = dict(record_like(doc, "custody_cursor"), gen=tail["gen"], time=tail["time"])
    cursor["body"] = dict(cursor["body"], position={"hash": "d" * 64, "height": 300})
    return insert_after(doc, end, [adjusted, balance, cursor])


def loss_past_the_gross_flow_cap(doc):
    lines = doc["journals"][0]["lines"]
    end = len(lines) - 1
    tail = json.loads(lines[end]["line"])
    house = "ff010000000000000000000000425443"
    held = [json.loads(i["line"]) for i in lines if json.loads(i["line"])["kind"] == "balance" and json.loads(i["line"])["account"] == house][-1]
    loss = -(2**125)
    body = signed_adjustment(doc, {"amount": str(loss), "asset": "BTC", "evidence": "a booked loss", "nonce": "d" * 32, "reason": "loss"})
    adjusted = {"account": house, "body": body, "fmt": 2, "gen": tail["gen"], "kind": "house_adjusted", "prev": "", "time": tail["time"]}
    balance = {"account": house, "body": dict(held["body"], available=str(int(held["body"]["available"]) + loss)), "fmt": 2, "gen": tail["gen"], "kind": "balance", "prev": "", "time": tail["time"]}
    return insert_after(doc, end, [adjusted, balance])


def quarantine_claiming_2_200(doc):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][0]["lines"]
    at = first(lines, "deposit_quarantined")
    record = json.loads(lines[at]["line"])
    record["body"]["identity"]["amount"] = str(2**200)
    items = [dict(i) for i in lines]
    items[at] = {"line": canonical(record), "hash": ""}
    doc["journals"][0]["lines"] = rechain(items, at)
    return doc


def wrong_asset_quarantined(doc):
    lines = doc["journals"][0]["lines"]
    end = len(lines) - 1
    tail = json.loads(lines[end]["line"])
    address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
    bound = {"account": "00000000000000000000000000000011", "body": {"address": address, "rail": "USDT/ethereum-anvil"}, "fmt": 2, "gen": tail["gen"], "kind": "deposit_address", "prev": "", "time": tail["time"]}
    identity = {"amount": str(10**27 + 1), "k": 0, "network": "ethereum-anvil", "to": address, "token": None, "txid": "9b" * 32}
    quarantined = {"account": None, "body": {"asset": "ETH", "block": {"hash": "9c" * 32, "height": 300}, "identity": identity, "occurrence": 1, "rail": "USDT/ethereum-anvil", "reason": "over_ceiling"}, "fmt": 2, "gen": tail["gen"], "kind": "deposit_quarantined", "prev": "", "time": tail["time"]}
    return insert_after(doc, end, [bound, quarantined])


LOWERED_USDT = 10**12
USDT_RAIL = "USDT/ethereum-anvil"
USDT_TOKEN = "0x5FbDB2315678afecb367f032d93F642f64180aa3"


def latest_markets(doc):
    changes = [json.loads(item["line"]) for item in doc["journals"][0]["lines"]]
    return [r for r in changes if r["kind"] == "limits_changed"][-1]["body"]["markets"]


def signed_as(doc, tag, body):
    sys.path.insert(0, str(HERE))
    import ed25519_rfc8032 as ed
    if tag == b"fbx-limits-changed-v1" and "markets" not in body:
        body = dict(body, markets=latest_markets(doc))
    secrets = [bytes.fromhex(s) for s in doc["operator_secrets"]]
    message = tag + canonical(body).encode()
    keys = sorted((ed.secret_to_public(s).hex(), s) for s in secrets)
    return dict(body, operators=[{"operator": k, "signature": ed.sign(s, message).hex()} for k, s in keys])


def certification(doc):
    return json.loads(doc["journals"][0]["lines"][2]["line"])["body"]["limits"]


def resigned_change(limits=None, nonce=None, tag=b"fbx-limits-changed-v1"):
    def build(doc):
        doc = copy.deepcopy(doc)
        lines = doc["journals"][0]["lines"]
        at = first(lines, "limits_changed")
        record = json.loads(lines[at]["line"])
        unsigned = {"limits": limits(doc) if limits else record["body"]["limits"], "markets": record["body"]["markets"], "nonce": nonce(doc) if nonce else record["body"]["nonce"]}
        record["body"] = signed_as(doc, tag, unsigned)
        lines[at] = {"line": canonical(record), "hash": ""}
        doc["journals"][0]["lines"] = rechain(lines, at)
        return doc
    return build


def asset_limits(asset, ceiling, day):
    def limits(doc):
        changed = copy.deepcopy(certification(doc))
        changed[asset] = {"ceiling": str(ceiling), "day": None if day is None else str(day), "exchange_day": None, "net": None}
        return changed
    return limits


def capped(asset, key):
    def limits(doc):
        changed = copy.deepcopy(certification(doc))
        changed[asset][key] = "1"
        return changed
    return limits


def usdt_ceiling(ceiling, day):
    def limits(doc):
        changed = copy.deepcopy(certification(doc))
        changed["USDT"] = {"ceiling": str(ceiling), "day": str(day), "exchange_day": None, "net": None}
        return changed
    return limits


def first_house_nonce(doc):
    return record_like(doc, "house_adjusted")["body"]["nonce"]


def after_the_change(records):
    def build(doc):
        lines = doc["journals"][0]["lines"]
        end = len(lines) - 1
        tail = json.loads(lines[end]["line"])
        made = [dict(r, fmt=2, gen=tail["gen"], prev="", time=r.get("time", tail["time"])) for r in records(doc)]
        return insert_after(doc, end, made)
    return build


def usdt_quarantine(amount, reason):
    identity = {"amount": str(amount), "k": 0, "network": "ethereum-anvil", "to": "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC", "token": USDT_TOKEN, "txid": "7c" * 32}
    return lambda doc: [{"account": None, "body": {"asset": "USDT", "block": {"hash": "7d" * 32, "height": 310}, "identity": identity, "occurrence": 1, "rail": USDT_RAIL, "reason": reason}, "kind": "deposit_quarantined"}]


def usdt_gain(amount, nonce):
    house = "ff010000000000000000000055534454"

    def records(doc):
        lines = doc["journals"][0]["lines"]
        held = [json.loads(i["line"]) for i in lines if json.loads(i["line"])["kind"] == "balance" and json.loads(i["line"])["account"] == house][-1]
        body = signed_as(doc, b"fbx-house-adjusted-v1", {"amount": str(amount), "asset": "USDT", "evidence": "a booked gain", "nonce": nonce(doc), "reason": "gain"})
        return [
            {"account": house, "body": body, "kind": "house_adjusted"},
            {"account": house, "body": dict(held["body"], available=str(int(held["body"]["available"]) + amount)), "kind": "balance"},
        ]
    return records


def btc_day_then_request(day, amount):
    user = "00000000000000000000000000000011"

    def records(doc):
        lines = doc["journals"][0]["lines"]
        held = [json.loads(i["line"]) for i in lines if json.loads(i["line"])["kind"] == "balance" and json.loads(i["line"])["account"] == user and json.loads(i["line"])["body"]["asset"] == "BTC"][-1]["body"] | {"book": None}
        limits = copy.deepcopy(certification(doc))
        limits["BTC"]["day"] = str(day)
        change = signed_as(doc, b"fbx-limits-changed-v1", {"limits": limits, "nonce": "71" * 16})
        request = {"amount": str(amount), "client_id": 4, "fee": "0", "rail": "BTC/bitcoin-regtest", "to": "bcrt1qtesterwithdrawaladdressxxxxxxxxxxx"}
        balance = dict(held, available=str(int(held["available"]) - amount), held=str(int(held["held"]) + amount))
        return [
            {"account": None, "body": change, "kind": "limits_changed"},
            {"account": user, "body": request, "kind": "withdrawal_requested"},
            {"account": user, "body": balance, "kind": "balance"},
        ]
    return records


def cancelled_twice(doc):
    lines = doc["journals"][0]["lines"]
    at = first(lines, "withdrawal_cancelled")
    again = [json.loads(lines[at]["line"]), json.loads(lines[at + 1]["line"])]
    return insert_after(doc, at + 1, [{k: r[k] for k in ("account", "body", "kind", "fmt", "gen", "time")} | {"prev": ""} for r in again])


BTC_USER = "00000000000000000000000000000011"
BTC_SUSPENSE = "ff020000000000000000000000425443"


def last_balance_body(doc, account, asset):
    lines = doc["journals"][0]["lines"]
    return [json.loads(i["line"]) for i in lines if json.loads(i["line"])["kind"] == "balance" and json.loads(i["line"])["account"] == account and json.loads(i["line"])["body"]["asset"] == asset][-1]["body"] | {"book": None}


def btc_identity(amount, byte):
    return {"amount": str(amount), "k": 0, "network": "bitcoin-regtest", "to": "bcrt1qdepositaddressforaccount11xxxxxxxxx", "token": None, "txid": byte * 32}


def moved(body, by):
    return dict(body, available=str(int(body["available"]) + by))


def btc_caps_then(entry, then):
    def records(doc):
        limits = copy.deepcopy(certification(doc))
        limits["BTC"].update(entry)
        change = signed_as(doc, b"fbx-limits-changed-v1", {"limits": limits, "nonce": "73" * 16})
        return [{"account": None, "body": change, "kind": "limits_changed"}] + then(doc)
    return records


def btc_credit(amount):
    def then(doc):
        body = {"block": {"hash": "7e" * 32, "height": 320}, "identity": btc_identity(amount, "7f"), "occurrence": 1, "rail": "BTC/bitcoin-regtest"}
        return [
            {"account": BTC_USER, "body": body, "kind": "deposit_credited"},
            {"account": BTC_USER, "body": moved(last_balance_body(doc, BTC_USER, "BTC"), amount), "kind": "balance"},
        ]
    return then


def btc_over_limit(amount, credit_out=False, raise_to=None):
    def then(doc):
        body = {"asset": "BTC", "block": {"hash": "7e" * 32, "height": 320}, "identity": btc_identity(amount, "7f"), "occurrence": 1, "rail": "BTC/bitcoin-regtest", "reason": "over_limit"}
        suspense = last_balance_body(doc, BTC_SUSPENSE, "BTC")
        made = [
            {"account": BTC_SUSPENSE, "body": body, "kind": "deposit_suspense"},
            {"account": BTC_SUSPENSE, "body": moved(suspense, amount), "kind": "balance"},
        ]
        if raise_to:
            limits = copy.deepcopy(certification(doc))
            limits["BTC"]["net"] = raise_to
            made.append({"account": None, "body": signed_as(doc, b"fbx-limits-changed-v1", {"limits": limits, "nonce": "74" * 16}), "kind": "limits_changed"})
        if credit_out:
            operator = record_like(doc, "suspense_credited")["body"]["operator"]
            out = {"evidence": "the sender proved the transfer was theirs", "identity": btc_identity(amount, "7f"), "occurrence": 1, "operator": operator}
            made += [
                {"account": BTC_USER, "body": out, "kind": "suspense_credited"},
                {"account": BTC_USER, "body": moved(last_balance_body(doc, BTC_USER, "BTC"), amount), "kind": "balance"},
                {"account": BTC_SUSPENSE, "body": suspense, "kind": "balance"},
            ]
        return made
    return then


def btc_request(amount, time=None):
    def then(doc):
        held = last_balance_body(doc, BTC_USER, "BTC")
        request = {"account": BTC_USER, "body": {"amount": str(amount), "client_id": 5, "fee": "0", "rail": "BTC/bitcoin-regtest", "to": "bcrt1qtesterwithdrawaladdressxxxxxxxxxxx"}, "kind": "withdrawal_requested"}
        balance = {"account": BTC_USER, "body": dict(held, available=str(int(held["available"]) - amount), held=str(int(held["held"]) + amount)), "kind": "balance"}
        if time:
            request["time"] = balance["time"] = time
        return [request, balance]
    return then


def eth_quarantined_on_its_own_rail_to_a_usdt_address(doc):
    address = "0x70997970C51812dc3A010C7d01b50e0d17dc79C8"
    identity = {"amount": str(10**27 + 1), "k": 0, "network": "ethereum-anvil", "to": address, "token": None, "txid": "8a" * 32}
    return [
        {"account": BTC_USER, "body": {"address": address, "rail": "USDT/ethereum-anvil"}, "kind": "deposit_address"},
        {"account": None, "body": {"asset": "ETH", "block": {"hash": "8b" * 32, "height": 330}, "identity": identity, "occurrence": 1, "rail": "ETH/ethereum-anvil", "reason": "over_ceiling"}, "kind": "deposit_quarantined"},
    ]


def failed_again(doc):
    lines = [json.loads(i["line"]) for i in doc["journals"][0]["lines"]]
    at = [n for n, r in enumerate(lines) if r["kind"] == "withdrawal_failed"][0]
    failure, account, house = lines[at], lines[at + 1], lines[at + 2]
    hold = int(next(r for r in lines if r["seq"] == failure["body"]["id"])["body"]["amount"])
    mine = last_balance_body(doc, account["account"], "BTC")
    theirs = last_balance_body(doc, house["account"], "BTC")
    return [
        {"account": failure["account"], "body": dict(failure["body"], occurrence=2), "kind": "withdrawal_failed"},
        {"account": account["account"], "body": dict(mine, available=str(int(mine["available"]) + hold), held=str(int(mine["held"]) - hold)), "kind": "balance"},
        {"account": house["account"], "body": moved(theirs, -int(failure["body"]["network_fee"])), "kind": "balance"},
    ]


def recovered_after_a_change(amount):
    def build(doc):
        launch = [json.loads(i["line"]) for i in doc["journals"][1]["lines"]]
        gen, t = launch[0]["gen"], launch[0]["time"]
        lowered = copy.deepcopy(launch[0]["body"]["limits"])
        lowered["USDT"] = {"ceiling": str(LOWERED_USDT), "day": "0", "exchange_day": None, "net": None}
        change = {"account": None, "body": signed_as(doc, b"fbx-limits-changed-v1", {"limits": lowered, "nonce": "5e" * 16}), "kind": "limits_changed"}
        records = launch + [change]
        for n, r in enumerate(records, 1):
            r.update(fmt=2, gen=gen, seq=n, time=t)
            r.setdefault("prev", "")
        items = rechain([{"line": canonical(r), "hash": ""} for r in records], 0)
        tip = items[-1]["hash"]
        recovery = {"account": None, "body": {"orphaned": [], "parent_gen": gen, "parent_hash": tip, "parent_seq": 3}, "fmt": 2, "gen": "e" * 32, "kind": "region_loss_recovery", "prev": tip, "seq": 4, "time": t}
        line = canonical(recovery)
        items.append({"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()})
        held = dict(usdt_quarantine(amount, "over_ceiling")(doc)[0], fmt=2, gen="e" * 32, seq=5, time=t, prev="")
        items.append({"line": canonical(held), "hash": ""})
        doc = copy.deepcopy(doc)
        doc["journals"][1]["lines"] = rechain(items, 4)
        return doc
    return build


def fee_ledger_after(kind, nth=0, held="0"):
    def build(doc):
        lines = doc["journals"][0]["lines"]
        at = first(lines, kind, nth)
        while at + 1 < len(lines) and json.loads(lines[at + 1]["line"])["kind"] == "balance":
            at += 1
        tail = json.loads(lines[at]["line"])
        fee = {"account": "ff030000000000000000000055534454", "body": {"asset": "USDT", "available": "0", "book": None, "held": held, "reserved": "0"}, "fmt": 2, "gen": tail["gen"], "kind": "balance", "prev": "", "time": tail["time"]}
        return insert_after(doc, at, [fee])
    return build


def reconciliation_cut_before_the_last(doc):
    lines = doc["journals"][0]["lines"]
    rec = first(lines, "reconciliation")
    first_rec = json.loads(lines[rec]["line"])
    cut = first_rec["body"]["cut"]["seq"]
    first_rec["body"]["cut"]["seq"] = cut - 1
    lines = [dict(i) for i in lines]
    lines[rec] = {"line": canonical(first_rec), "hash": ""}
    doc = copy.deepcopy(doc)
    doc["journals"][0]["lines"] = rechain(lines, rec)
    second = json.loads(doc["journals"][0]["lines"][rec]["line"])
    second["body"]["cut"]["seq"] = cut
    refusal = {"account": "00000000000000000000000000000011", "body": {"book": "BTC-USDT", "expected": 5, "lots": 6, "order": 1, "price": 10200000, "queued_at": None, "reason": "frozen", "reference": 10200000, "request": "modify"}, "fmt": 2, "gen": second["gen"], "kind": "request_refused", "prev": "", "time": second["time"]}
    return insert_after(doc, rec, [second, refusal])


def recovery_restores_the_replay(doc):
    launch = [json.loads(i["line"]) for i in doc["journals"][1]["lines"]]
    gen = launch[0]["gen"]
    t = launch[0]["time"]
    account = "00000000000000000000000000000011"
    rail = "BTC/bitcoin-regtest"
    address = "bcrt1qdepositaddressforaccount11xxxxxxxxx"
    identity = {"amount": "50000", "k": 0, "network": "bitcoin-regtest", "to": address, "token": None, "txid": "ef" * 32}
    credit = {"block": {"hash": "aa" * 32, "height": 201}, "identity": identity, "occurrence": 1, "rail": rail}
    balance = {"asset": "BTC", "available": "50000", "book": None, "held": "0", "reserved": "0"}
    records = launch + [
        {"account": account, "body": {}, "kind": "account_opened"},
        {"account": account, "body": {"address": address, "rail": rail}, "kind": "deposit_address"},
        {"account": account, "body": credit, "kind": "deposit_credited"},
        {"account": account, "body": balance, "kind": "balance"},
    ]
    for n, r in enumerate(records, 1):
        r.update(fmt=2, gen=gen, seq=n, time=t)
        r.setdefault("prev", "")
    items = rechain([{"line": canonical(r), "hash": ""} for r in records], 0)
    parent = json.loads(items[3]["line"])
    recovery = {"account": None, "body": {"orphaned": [f"{gen}/{5:020d}"], "parent_gen": gen, "parent_hash": items[3]["hash"], "parent_seq": 4}, "fmt": 2, "gen": "e" * 32, "kind": "region_loss_recovery", "prev": items[3]["hash"], "seq": 5, "time": t}
    line = canonical(recovery)
    items.append({"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()})
    again = [dict(records[4], gen="e" * 32, seq=6, prev=""), dict(records[5], gen="e" * 32, seq=7, prev="")]
    for r in again:
        items.append({"line": canonical(r), "hash": ""})
    doc = copy.deepcopy(doc)
    doc["journals"][1]["lines"] = rechain(items, 6)
    assert parent["seq"] == 4
    return doc


def with_format_1_money(doc, account="00000000000000000000000000000099"):
    return with_format_1_records(doc, [
        {"account": account, "body": {}, "kind": "account_opened"},
        {"account": account, "body": {"credits": [{"amount": "10000000", "asset": "BTC"}, {"amount": "10000000000", "asset": "USDT"}], "day": 20397}, "kind": "faucet_credit"},
        {"account": account, "body": {"asset": "BTC", "available": "10000000", "book": None, "reserved": "0"}, "kind": "balance"},
        {"account": account, "body": {"asset": "USDT", "available": "10000000000", "book": None, "reserved": "0"}, "kind": "balance"},
    ], 10000000, {"BTC": "10000000", "USDT": "10000000000"})


def with_format_1_snapshot(doc, cut):
    gen = json.loads(doc["journals"][0]["lines"][0]["line"])["gen"]
    built = with_format_1_records(doc, [
        {"account": None, "body": {"covers_gen": gen, "covers_seq": 2, "digest": "ab" * 32, "format": 3}, "kind": "snapshot"},
    ], 0)
    lines = built["journals"][0]["lines"]
    rec = first(lines, "reconciliation")
    record = json.loads(lines[rec]["line"])
    record["body"].update(cut={"gen": gen, "seq": cut}, owed="0", holdings="0", difference="17500")
    items = [dict(i) for i in lines]
    items[rec] = {"line": canonical(record), "hash": ""}
    built["journals"][0]["lines"] = rechain(items, rec)
    return built


def with_format_1_records(doc, extra, owed_delta, baseline=None):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][0]["lines"]
    records = [json.loads(i["line"]) for i in lines]
    launch, listing = records[0], records[1]
    gen, t = launch["gen"], listing["time"]
    for n, r in enumerate(extra, 3):
        r.update(fmt=1, gen=gen, seq=n, time=t, prev="")
    shift = len(extra)
    moved = lambda s: s + shift if s > 2 else s
    for r in records[2:]:
        r["seq"] += shift
        b = r["body"]
        if r["kind"].startswith("withdrawal_") and r["kind"] != "withdrawal_requested":
            b["id"] = moved(b["id"])
        if r["kind"] == "outcome":
            b["batch_seq"] = moved(b["batch_seq"])
        if r["kind"] == "segment_confirmed":
            g, s = b["segment"].split("/")
            b["segment"] = f"{g}/{moved(int(s)):020d}"
            b["last"]["seq"] = moved(b["last"]["seq"])
        if r["kind"] == "reconciliation":
            b["cut"]["seq"] = moved(b["cut"]["seq"])
            for o in b["final_unjournaled_out"]:
                o["id"] = moved(o["id"])
            b["owed"] = str(int(b["owed"]) + owed_delta)
            b["holdings"] = str(int(b["holdings"]) + owed_delta)
    head = rechain([{"line": canonical(r), "hash": ""} for r in records[:2] + extra], 0)
    upgrade = records[2]
    upgrade["body"]["baseline"].update(baseline or {})
    upgrade["body"]["parent_seq"] = 2 + shift
    upgrade["body"]["parent_hash"] = head[-1]["hash"]
    upgrade["prev"] = head[-1]["hash"]
    rest = [{"line": canonical(r), "hash": ""} for r in records[2:]]
    doc["journals"][0]["lines"] = rechain(head + rest, len(head))
    return doc


def cut_at_format_1_launch(doc):
    built = cut_in_format_1(doc)
    lines = built["journals"][0]["lines"]
    rec = first(lines, "reconciliation")
    record = json.loads(lines[rec]["line"])
    record["body"]["cut"]["seq"] = 1
    items = [dict(i) for i in lines]
    items[rec] = {"line": canonical(record), "hash": ""}
    built["journals"][0]["lines"] = rechain(items, rec)
    return built


def recovery_to_an_orphaned_parent(doc):
    built = recovery_restores_the_replay(doc)
    items = built["journals"][1]["lines"]
    orphan = json.loads(items[4]["line"])
    tail = json.loads(items[-1]["line"])
    recovery = {"account": None, "body": {"orphaned": [], "parent_gen": orphan["gen"], "parent_hash": items[4]["hash"], "parent_seq": orphan["seq"]}, "fmt": 2, "gen": "f" * 32, "kind": "region_loss_recovery", "prev": items[4]["hash"], "seq": orphan["seq"] + 1, "time": tail["time"]}
    line = canonical(recovery)
    built["journals"][1]["lines"] = items + [{"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()}]
    return built


def cut_in_format_1(doc):
    lines = doc["journals"][0]["lines"]
    rec = first(lines, "reconciliation")
    record = json.loads(lines[rec]["line"])
    record["body"]["cut"] = {"gen": json.loads(lines[1]["line"])["gen"], "seq": 2}
    record["body"]["owed"] = "0"
    record["body"]["holdings"] = "0"
    record["body"]["difference"] = "17500"
    doc = copy.deepcopy(doc)
    items = [dict(i) for i in lines]
    items[rec] = {"line": canonical(record), "hash": ""}
    doc["journals"][0]["lines"] = rechain(items, rec)
    return doc


MAINNET = TESTS / "record_lines_mainnet.json"
SECRETS = ["14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8", "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d"]
TETHER = "0xdac17f958d2ee523a2206206994597c13d831ec7"
SEAT_A = "0000000000000000000000000000a001"
SEAT_B = "0000000000000000000000000000a002"
NOT_ENROLLED = "0000000000000000000000000000a003"
BIP_350_VALID = [
    ("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4", 0, "751e76e8199196d454941c45d1b3a323f1433bd6"),
    ("bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0", 1, "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"),
]
BIP_350_INVALID = [
    "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqh2y7hd",
    "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kemeawh",
    "tc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vq5zuyut",
    "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t5",
]


def modules():
    sys.path.insert(0, str(HERE))
    import bech32_bip350
    import ed25519_rfc8032
    import journal_lines
    return journal_lines, bech32_bip350, ed25519_rfc8032


ORACLE = {}


def oracle(paths):
    jl = modules()[0]
    if not hasattr(jl.ed25519_rfc8032.verify, "cache_info"):
        jl.ed25519_rfc8032.verify = functools.cache(jl.ed25519_rfc8032.verify)
        jl.secp256k1_sec1.recover = functools.cache(jl.secp256k1_sec1.recover)
    out, failed = [], 0
    for check, path in jl.checks([str(p) for p in paths]):
        key = (check.__name__, path == jl.LINES_MAINNET, path.read_bytes())
        if key not in ORACLE:
            printed = io.StringIO()
            try:
                with contextlib.redirect_stdout(printed):
                    ORACLE[key] = (check(path), printed.getvalue(), "")
            except Exception:
                ORACLE[key] = (0, printed.getvalue(), traceback.format_exc())
        fails, stdout, crash = ORACLE[key]
        out.append(stdout)
        if crash:
            return subprocess.CompletedProcess(paths, 1, "".join(out), crash)
        failed += fails
    return subprocess.CompletedProcess(paths, 1 if failed else 0, "".join(out), f"{failed} failed\n" if failed else "")


def codec_problems():
    jl, bech, _ = modules()
    found = []
    for address, version, program in BIP_350_VALID:
        if bech.decode("bc", address) != (version, list(bytes.fromhex(program))) or bech.encode("bc", version, bytes.fromhex(program)) != address:
            found.append(f"BIP 350's valid address {address} does not decode to its program")
        if not jl.canonical_address("BTC/bitcoin", address):
            found.append(f"BIP 350's valid address {address} is not canonical")
    for address in BIP_350_INVALID + ["BC1QW508D6QEJXTDG4Y5R3ZARVARY0C5XW7KV8F3T4", "bc1zw508d6qejxtdg4y5r3zarvaryvaxxpcs"]:
        if jl.canonical_address("BTC/bitcoin", address):
            found.append(f"{address} is taken as a canonical mainnet address")
    if jl.keccak256(b"").hex() != "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470":
        found.append("Keccak-256 of the empty string")
    if jl.keccak256(b"abc").hex() != "4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45":
        found.append("Keccak-256 of abc")
    return found


def network_part_problems():
    jl, bech, _ = modules()
    found = []
    for evidence, taken in (("AA==", False), ("AAAA", False), (wallet_proof("BTC/bitcoin-regtest", "W1"), True)):
        if jl.is_wallet_proof("BTC/bitcoin-regtest", evidence) != taken:
            found.append(f"Bitcoin evidence {evidence[:12]!r} is {'refused' if taken else 'taken'}: evidence is one witness stack of at least one item (plan 1zs slice 15 part 2b, L3)")
    script = b"\x00\x14" + bytes([7] * 20)
    try:
        jl.script_address(script)
        found.append("script_address falls back to the bc part when its caller names none (plan 1zs slice 15 part 2b, row 48)")
    except TypeError:
        pass
    for network, part in (("bitcoin", "bc"), ("bitcoin-testnet4", "tb"), ("bitcoin-regtest", "bcrt")):
        if jl.script_address(script, part) != bech.encode(part, 0, bytes([7] * 20)):
            found.append(f"a P2WPKH script does not read as its {part} address")
        address = bech.encode(part, 0, bytes([7] * 20))
        for other in ("bitcoin", "bitcoin-testnet4", "bitcoin-regtest"):
            if jl.canonical_address(f"BTC/{other}", address) != (other == network):
                found.append(f"{address} on BTC/{other}")
    terms = {"kind": "send", "destination": bech.encode("tb", 0, bytes([7] * 20)), "amount": "1", "inputs_or_nonce": []}
    problems = jl.terms_problems("BTC/bitcoin-signet", "00", terms, None, set())
    if not any("in neither family" in p for p in problems):
        found.append(f"a preparation on a network in neither family is not refused for it (plan 1zs slice 15 part 2b, row 49): {problems}")
    if jl.canonical_address("USDT/tron-nile", "0x70997970c51812dc3a010c7d01b50e0d17dc79c8"):
        found.append("an address on a network in neither family is canonical")
    return found


OWNER_WALLET_DIGESTS = {f"owner wallet {i}": bytes.fromhex(h) for i, h in enumerate([
    "9414a047a64fe78886ba974892a981f664b1d76392b55f212c5dc9d79980f3d6",
    "2dab38adbaa3000ba2e16914e86cb6b30445cb6bbfe60b3a81cef63a4c8e13b8",
    "35f435594757d88527065ed697cfaf5f32dc33512178686809e48c3050c85951",
    "dccca9b9bdd7bfe47e827c8354d18752bf7018de75c76550742898907cba5873",
    "ec043f7f3da6738fbccc1e99f208aad725f4447d2d76cc4eb18456f8319cbd00",
    "1bae2e472bf9dd89980d02960ad4048363cd67d5014d02a0c330d329aad7123d",
    "dd0e6a3f66ae129823c76d3d2a6c25501536804b7e275ea9218589ddfb5f0b31",
], 1)}


def label_digest(label):
    return OWNER_WALLET_DIGESTS.get(label) or hashlib.sha256(label.encode()).digest()


def label_hex(label, n=64):
    return label_digest(label).hex()[:n]


def label_bytes(label, n):
    out = b""
    while len(out) < n:
        out += hashlib.sha256(f"{label} {len(out)}".encode()).digest()
    return out[:n]


def btc_address(label, taproot=False):
    _, bech, _ = modules()
    program = label_digest(label)[:32 if taproot else 20]
    return bech.encode("bc", 1 if taproot else 0, program)


def eth_address(label):
    return "0x" + label_hex(label, 40)


def output_script(address):
    _, bech, _ = modules()
    version, program = bech.decode(address[:address.rindex("1")], address)
    return bytes([0x51 if version else 0, len(program)]) + bytes(program)


def der_signature(r, s, sighash=1):
    def integer(v):
        raw = v.to_bytes((v.bit_length() + 8) // 8, "big")
        return b"\x02" + bytes([len(raw)]) + raw
    body = integer(r) + integer(s)
    return b"\x30" + bytes([len(body)]) + body + bytes([sighash])


def house_rs(txid):
    return tuple(int.from_bytes(label_bytes(f"signature {part} {txid}", 32), "big") % 2**253 + 2**253 for part in "rs")


def house_signature(txid, sighash=1):
    return der_signature(*house_rs(txid), sighash)


def house_key(txid, attempt=0):
    point = modules()[0].secp256k1_sec1.lift_x(int.from_bytes(label_bytes(f"key {txid} {attempt}", 32), "big"), 0)
    return house_key(txid, attempt + 1) if point is None else b"\x02" + point[0].to_bytes(32, "big")


def der_padded_r(txid):
    r, s = (v.to_bytes(32, "big") for v in house_rs(txid))
    body = b"\x02\x21\x00" + r + b"\x02\x20" + s
    return b"\x30" + bytes([len(body)]) + body + b"\x01"


def uncompressed_key(txid):
    x = int.from_bytes(house_key(txid)[1:], "big")
    _, y = modules()[0].secp256k1_sec1.lift_x(x, 0)
    return b"\x04" + x.to_bytes(32, "big") + y.to_bytes(32, "big")


def bitcoin_shape_row_problems():
    jl = modules()[0]
    shape, n = jl.BITCOIN_SHAPE, jl.SECP256K1_ORDER
    coin = DEPOSIT_BTC["txid"]
    r, s = house_rs(coin)
    r_bytes, s_bytes = r.to_bytes(32, "big"), s.to_bytes(32, "big")
    def der(r_raw, s_raw, flag=b"\x01", inside=b""):
        body = b"\x02" + bytes([len(r_raw)]) + r_raw + b"\x02" + bytes([len(s_raw)]) + s_raw + inside
        return b"\x30" + bytes([len(body)]) + body + flag
    high_r = b"\x00\x80" + b"\x11" * 31
    rows = [
        ("a 72-byte signature, r at least 2^255 with its pad", der(high_r, s_bytes), None),
        ("s exactly n/2", der(r_bytes, (n // 2).to_bytes(32, "big")), None),
        ("the 9-byte r = 1, s = 1", der(b"\x01", b"\x01"), None),
        ("a negative r", der(high_r[1:], s_bytes), shape["der"]),
        ("a negative s", der(r_bytes, b"\x80" + b"\x11" * 31), shape["der"]),
        ("a zero-length r", der(b"", s_bytes), shape["der"]),
        ("a sequence length one too long", (lambda d: d[:1] + bytes([d[1] + 1]) + d[2:])(der(r_bytes, s_bytes)), shape["der"]),
        ("s with excess zero padding", der(r_bytes, b"\x00" + s_bytes), shape["der"]),
        ("a byte inside the sequence after s", der(r_bytes, s_bytes, inside=b"\x00"), shape["der"]),
        ("no flag byte", der(r_bytes, s_bytes, flag=b""), shape["der"]),
        ("s = n/2 + 1", der(r_bytes, (n // 2 + 1).to_bytes(32, "big")), shape["range"]),
        ("r = 0", der(b"\x00", s_bytes), shape["range"]),
        ("s = 0", der(r_bytes, b"\x00"), shape["range"]),
    ]
    found = []
    if len(rows[0][1]) != 72:
        found.append(f"the 72-byte row is {len(rows[0][1])} bytes")
    for what, signature, want in rows:
        tx, _ = bitcoin_tx([(coin, 0)], [(ADDRESSES["W1"], 20000)], witness=lambda t, sig=signature: [sig, house_key(t)])
        got = jl.bitcoin_shape_problem(bytes.fromhex(tx))
        if got != want:
            found.append(f"the house wallet's shape answers {got!r} for {what}, not {want!r} (plan 1zs section 2.5, review round 1)")
    empty = bytes.fromhex("020000000001000000000000")
    if jl.bitcoin_shape_problem(empty) != shape["whole"]:
        found.append(f"the house wallet's shape answers {jl.bitcoin_shape_problem(empty)!r} for a segwit marker with no input, not B0")
    return found


def house_witness(txid):
    return [house_signature(txid), house_key(txid)]


def bitcoin_tx(inputs, outputs, empty_witness=False, version=2, sequence=0xFFFFFFFD, lock=0, script_sig=b"", witness=house_witness, segwit=True):
    def serialise(with_witness):
        out = version.to_bytes(4, "little") + (b"\x00\x01" if with_witness else b"") + bytes([len(inputs)])
        for txid, vout in inputs:
            out += bytes.fromhex(txid)[::-1] + vout.to_bytes(4, "little") + bytes([len(script_sig)]) + script_sig + (sequence(txid) if callable(sequence) else sequence).to_bytes(4, "little")
        out += bytes([len(outputs)])
        for address, value in outputs:
            script = output_script(address)
            out += value.to_bytes(8, "little") + bytes([len(script)]) + script
        if with_witness:
            for txid, _ in inputs:
                items = [] if empty_witness else witness(txid)
                out += bytes([len(items)]) + b"".join(bytes([len(item)]) + item for item in items)
        return out + lock.to_bytes(4, "little")
    txid = hashlib.sha256(hashlib.sha256(serialise(False)).digest()).digest()[::-1].hex()
    return serialise(segwit).hex(), txid


def rlp(value):
    def prefix(n, base):
        if n < 56:
            return bytes([base + n])
        size = n.to_bytes((n.bit_length() + 7) // 8, "big")
        return bytes([base + 55 + len(size)]) + size
    if isinstance(value, list):
        payload = b"".join(rlp(v) for v in value)
        return prefix(len(payload), 0xC0) + payload
    if isinstance(value, int):
        value = value.to_bytes((value.bit_length() + 7) // 8, "big")
    if len(value) == 1 and value[0] < 0x80:
        return value
    return prefix(len(value), 0x80) + value


def ethereum_tx(nonce, to, data, chain=1, tail=b"", key=0, **changed):
    jl = modules()[0]
    fields = [chain, nonce, 2 * 10**9, 40 * 10**9, 60000, bytes.fromhex(to[2:]), 0, data, []]
    names = ["chain", "nonce", "tip", "cap", "gas", "to", "value", "data", "access", "parity", "r", "s"]
    for name, value in changed.items():
        if names.index(name.removeprefix("raw_")) < 9:
            fields[names.index(name.removeprefix("raw_"))] = value
    r, s, parity = secp().sign(bytes.fromhex(ANVIL[key]), jl.keccak256(b"\x02" + rlp(fields)))
    fields += [parity, r, s]
    for name, value in changed.items():
        if names.index(name.removeprefix("raw_")) >= 9:
            fields[names.index(name.removeprefix("raw_"))] = value
    raw = b"\x02" + rlp(fields) + tail
    return raw.hex(), jl.keccak256(raw).hex()


def usdt_transfer(destination, amount):
    return bytes.fromhex("a9059cbb") + bytes(12) + bytes.fromhex(destination[2:]) + amount.to_bytes(32, "big")


def at(minutes, micro=0):
    return (datetime.datetime(2026, 11, 20) + datetime.timedelta(minutes=minutes, microseconds=micro)).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


class Seq:
    def __init__(self, name):
        self.name = name


def resolve(value, seqs):
    if isinstance(value, Seq):
        return seqs[value.name]
    if isinstance(value, dict):
        return {k: resolve(v, seqs) for k, v in value.items()}
    if isinstance(value, list):
        return [resolve(v, seqs) for v in value]
    return value


def mk(kind, body, time, account=None, name=None, **extra):
    return dict(extra, kind=kind, body=body, time=time, account=account, name=name)


def balance(account, asset, available, time, held=0, reserved=0, book=None, name=None):
    return mk("balance", {"asset": asset, "available": str(available), "book": book, "held": str(held), "reserved": str(reserved)}, time, account, name)


def identity(amount, k, network, to, token, label):
    return {"amount": str(amount), "k": k, "network": network, "to": to, "token": token, "txid": label_hex(label)}


def block(label, height):
    return {"hash": label_hex("block " + label), "height": height}


def wallet_proof(rail, label):
    if rail.startswith("BTC/"):
        return base64.b64encode(b"\x02\x47\x30" + label_bytes("proof " + label, 70) + b"\x21\x02" + label_bytes("proof key " + label, 32)).decode()
    return "0x" + label_hex("proof r " + label) + label_hex("proof s " + label) + "1b"


def wallet(kind, rail, address, label, time, name=None, active_at=None, recovery=None):
    body = {"address": address, "nonce": label_hex("nonce " + label, 32), "operators": [], "rail": rail}
    if kind == "owner_wallet_added":
        body.update(active_at=active_at, evidence=wallet_proof(rail, label))
    if kind == "owner_wallet_confirmed":
        body["recovery"] = recovery
    return mk(kind, body, time, name=name)


def house_address(rail, address, time, name=None):
    jl = modules()[0]
    asset = rail.split("/")[0]
    return signed("house_address", f"house {rail} {address}", time, name, address=address, asset=asset, rail=rail) | {"account": jl.ledger_id("01", asset)}


def signed(kind, label, time, name=None, **fields):
    return mk(kind, dict(fields, nonce=label_hex("nonce " + label, 32), operators=[]), time, name=name)


ANVIL_ADDRESSES = ["0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266", "0x70997970c51812dc3a010c7d01b50e0d17dc79c8", "0x3c44cdddb6a900fa2b585dd299e03d12fa4293bc", "0x90f79bf6eb2c4f870365e785982e1f101e93b906"]
ADDRESSES = {
    "btc house": btc_address("btc house"), "deposit A btc": btc_address("deposit A btc"), "deposit B btc": btc_address("deposit B btc"),
    "W1": btc_address("owner wallet 1"), "W3": btc_address("owner wallet 3", taproot=True), "W5": btc_address("owner wallet 5"),
    "stranger btc": btc_address("stranger btc"), "eth house": ANVIL_ADDRESSES[0], "deposit A usdt": eth_address("deposit A usdt"),
    "W2": eth_address("owner wallet 2"), "W4": eth_address("owner wallet 4"), "W6": eth_address("owner wallet 6"), "stranger eth": eth_address("stranger eth"),
}
GEN_1 = label_hex("mainnet generation 1", 32)
GEN_2 = label_hex("mainnet generation 2", 32)
PILOT_LIMITS = {
    "BTC": {"ceiling": "2100000000000000", "day": "50000", "exchange_day": "50000", "net": "50000"},
    "ETH": {"ceiling": "1000000000000000000000000000", "day": None, "exchange_day": None, "net": None},
    "TRX": {"ceiling": "1000000000000000000", "day": None, "exchange_day": None, "net": None},
    "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"},
}
PILOT_FIVE_LIMITS = {
    "BTC": {"ceiling": "2100000000000000", "day": "1800000", "deposit_day": "180000", "exchange_day": "1800000", "net": "90000"},
    "ETH": {"ceiling": "1000000000000000000000000000", "day": None, "deposit_day": None, "exchange_day": None, "net": None},
    "TRX": {"ceiling": "1000000000000000000", "day": None, "deposit_day": None, "exchange_day": None, "net": None},
    "USDT": {"ceiling": "1000000000000000000", "day": "1000000000", "deposit_day": "100000000", "exchange_day": "1000000000", "net": "50000000"},
}
PILOT_MARKETS = {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10000000000, "max_value": "1000000000000", "min_price": 1}}
DEPOSIT_BTC = identity(30000, 0, "bitcoin", ADDRESSES["deposit A btc"], None, "deposit btc 1")
STRANGER_USDT = identity(5000000, 3, "ethereum", ADDRESSES["deposit A usdt"], TETHER, "deposit usdt from a stranger")
CREDIT_USDT = identity(45000000, 7, "ethereum", ADDRESSES["deposit A usdt"], TETHER, "deposit usdt 1")
OVER_USDT = identity(10000000, 2, "ethereum", ADDRESSES["deposit A usdt"], TETHER, "deposit usdt 2")
STOPPED_USDT = identity(1000000, 4, "ethereum", ADDRESSES["deposit A usdt"], TETHER, "deposit usdt while paused")
SPENT = [{"txid": DEPOSIT_BTC["txid"], "vout": 0}]


def mainnet_specs(tail=True):
    jl, _, ed = modules()
    a = ADDRESSES
    house = {asset: jl.ledger_id("01", asset) for asset in ("BTC", "ETH", "USDT")}
    suspense = jl.ledger_id("02", "USDT")
    operators = sorted(ed.secret_to_public(bytes.fromhex(s)).hex() for s in SECRETS)
    rails = [{"minimum": "10000", "rail": "BTC/bitcoin", "token": None}, {"minimum": "0", "rail": "ETH/ethereum", "token": None}, {"minimum": "1000000", "rail": "USDT/ethereum", "token": TETHER}]
    lowered = copy.deepcopy(PILOT_FIVE_LIMITS)
    lowered["BTC"]["exchange_day"] = "40000"
    btc_tx, btc_txid = bitcoin_tx([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["btc house"], 8590)])
    usdt_tx, usdt_txid = ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000000))
    btc_id, usdt_id = Seq("btc request"), Seq("usdt request")
    return copy.deepcopy([
        mk("launch", {"assets": jl.ASSETS_2, "limits": PILOT_FIVE_LIMITS, "markets": PILOT_MARKETS, "operators": operators, "rails": rails, "rule_version": 2}, at(0), name="launch"),
        mk("book_listed", dict(jl.LISTING, rule_version=2), at(0)),
        mk("account_opened", {}, at(1), SEAT_A),
        signed("pilot_account_enrolled", "enrol A", at(1), "enrol A", account=SEAT_A, seat="retail-1"),
        mk("account_opened", {}, at(1), SEAT_B),
        signed("pilot_account_enrolled", "enrol B", at(1), "enrol B", account=SEAT_B, seat="retail-2"),
        mk("account_opened", {}, at(1), NOT_ENROLLED),
        house_address("BTC/bitcoin", a["btc house"], at(1), "house btc"),
        house_address("USDT/ethereum", a["eth house"], at(1), "house usdt"),
        house_address("ETH/ethereum", a["eth house"], at(1), "house eth"),
        wallet("owner_wallet_added", "BTC/bitcoin", a["W1"], "add W1", at(2), "add W1", active_at=at(1442)),
        wallet("owner_wallet_added", "USDT/ethereum", a["W2"], "add W2", at(2), "add W2", active_at=at(1442)),
        wallet("owner_wallet_added", "BTC/bitcoin", a["W3"], "add W3", at(3), "add W3", active_at=at(1443)),
        mk("limits_changed", {"limits": lowered, "markets": PILOT_MARKETS, "nonce": label_hex("nonce limits", 32), "operators": []}, at(5), name="limits"),
        mk("deposit_address", {"address": a["deposit A btc"], "rail": "BTC/bitcoin"}, at(1500), SEAT_A, "address A btc"),
        mk("deposit_address", {"address": a["deposit A usdt"], "rail": "USDT/ethereum"}, at(1500), SEAT_A, "address A usdt"),
        mk("deposit_credited", {"block": block("btc 1", 870001), "identity": DEPOSIT_BTC, "occurrence": 1, "origin": [a["W1"]], "rail": "BTC/bitcoin"}, at(1501), SEAT_A, "credit btc"),
        balance(SEAT_A, "BTC", 30000, at(1501), name="credit btc balance"),
        mk("deposit_suspense", {"asset": "USDT", "block": block("eth 1", 26403700), "identity": STRANGER_USDT, "occurrence": 1, "origin": [a["stranger eth"]], "rail": "USDT/ethereum", "reason": "unknown_origin"}, at(1502), suspense, "unknown"),
        balance(suspense, "USDT", 5000000, at(1502)),
        mk("deposit_credited", {"block": block("eth 2", 26403701), "identity": CREDIT_USDT, "occurrence": 1, "origin": [a["W2"]], "rail": "USDT/ethereum"}, at(1502), SEAT_A, "credit usdt"),
        balance(SEAT_A, "USDT", 45000000, at(1502)),
        mk("deposit_suspense", {"asset": "USDT", "block": block("eth 3", 26403702), "identity": OVER_USDT, "occurrence": 1, "origin": [a["W2"]], "rail": "USDT/ethereum", "reason": "over_limit"}, at(1502), suspense, "over limit"),
        balance(suspense, "USDT", 15000000, at(1502)),
        mk("funding_stop", {"on": True, "rail": "USDT/ethereum"}, at(1503), name="stop on"),
        mk("funding_stop", {"on": False, "rail": "USDT/ethereum"}, at(1504), name="stop off"),
        mk("withdrawal_requested", {"amount": "20000", "client_id": 1, "fee": "0", "rail": "BTC/bitcoin", "to": a["W1"]}, at(1505), SEAT_A, "btc request"),
        balance(SEAT_A, "BTC", 10000, at(1505), held=20000),
        mk("attempt_authorized", {"amount": "20000", "attempt": 1, "destination": a["W1"], "fence": 2, "id": btc_id, "inputs_or_nonce": SPENT, "kind": "send"}, at(1506), SEAT_A, "btc authorized"),
        mk("withdrawal_prepared", {"attempt": 1, "change": 1, "expiry": None, "fence": 2, "id": btc_id, "kind": "send", "network_fee": "1410", "tx": btc_tx, "txid": btc_txid}, at(1506), SEAT_A, "btc prepared"),
        mk("withdrawal_broadcast", {"attempt": 1, "id": btc_id, "reason": None, "result": "broadcast"}, at(1507), SEAT_A, "btc broadcast"),
        mk("withdrawal_sent", {"attempt": 1, "id": btc_id, "txid": btc_txid}, at(1507), SEAT_A, "btc sent"),
        mk("withdrawal_completed", {"attempt": 1, "block": block("btc 2", 870007), "gas": None, "id": btc_id, "network_fee": "1410", "occurrence": 1, "txid": btc_txid}, at(1530), SEAT_A, "btc completed"),
        balance(SEAT_A, "BTC", 10000, at(1530), name="btc completed balance"),
        balance(house["BTC"], "BTC", -1410, at(1530), name="btc completed house"),
        wallet("owner_wallet_removed", "BTC/bitcoin", a["W3"], "remove W3", at(1531), "remove W3"),
        mk("withdrawal_requested", {"amount": "10000000", "client_id": 2, "fee": "0", "rail": "USDT/ethereum", "to": a["W2"]}, at(1540), SEAT_A, "usdt request"),
        balance(SEAT_A, "USDT", 35000000, at(1540), held=10000000),
        mk("attempt_authorized", {"amount": "10000000", "attempt": 1, "destination": a["W2"], "fence": 3, "id": usdt_id, "inputs_or_nonce": 0, "kind": "send"}, at(1541), SEAT_A, "usdt authorized"),
        mk("withdrawal_prepared", {"attempt": 1, "change": None, "expiry": None, "fence": 3, "id": usdt_id, "kind": "send", "network_fee": "2400000000000000", "tx": usdt_tx, "txid": usdt_txid}, at(1541), SEAT_A, "usdt prepared"),
        mk("withdrawal_broadcast", {"attempt": 1, "id": usdt_id, "reason": None, "result": "broadcast"}, at(1542), SEAT_A, "usdt broadcast"),
        mk("withdrawal_sent", {"attempt": 1, "id": usdt_id, "txid": usdt_txid}, at(1542), SEAT_A, "usdt sent"),
        mk("rail_paused", {"cause": "uncertain_send", "nonce": label_hex("nonce pause uncertain", 32), "operators": [], "rail": "USDT/ethereum"}, at(1560), name="pause uncertain"),
        signed("attempt_resolved", "resolved", at(1570), "resolved", attempt=1, block=block("eth 4", 26403760), gas=gas(60000, 40 * GWEI), network_fee="2400000000000000", evidence="receipt status 1 in block 26403760; Transfer log and the token balances of the house and the destination agree on both providers", id=usdt_id, occurrence=1, outcome="paid") | {"account": SEAT_A},
        balance(SEAT_A, "USDT", 35000000, at(1570), name="resolved balance"),
        balance(house["ETH"], "ETH", -2400000000000000, at(1570), name="resolved house"),
        mk("deposit_suspense", {"asset": "USDT", "block": block("eth 5", 26403765), "identity": STOPPED_USDT, "occurrence": 1, "origin": [a["W2"]], "rail": "USDT/ethereum", "reason": "rail_stopped"}, at(1575), suspense, "stopped"),
        balance(suspense, "USDT", 16000000, at(1575), name="stopped balance"),
        signed("rail_resumed", "resume usdt", at(1580), "resume usdt", rail="USDT/ethereum"),
        mk("suspense_credited", {"evidence": "the owner's own deposit held while the rail was paused", "identity": STOPPED_USDT, "occurrence": 1, "operator": operators[0]}, at(1585), SEAT_A, "stopped out"),
        balance(SEAT_A, "USDT", 36000000, at(1585), name="stopped out balance"),
        balance(suspense, "USDT", 15000000, at(1585), name="stopped out suspense"),
        mk("suspense_credited", {"evidence": "the owner's own over-limit deposit, credited once room freed", "identity": OVER_USDT, "occurrence": 1, "operator": operators[0]}, at(1590), SEAT_A, "credit out"),
        balance(SEAT_A, "USDT", 46000000, at(1590), name="credit out balance"),
        balance(suspense, "USDT", 5000000, at(1590), name="credit out suspense"),
        mk("order_accepted", {"book": "BTC-USDT", "client_id": 1, "lots": 1, "price": 10200000, "reference": 10200000, "side": "sell", "tif": "gtc"}, at(1600), SEAT_A, "order"),
        balance(SEAT_A, "BTC", 0, at(1600), reserved=10000, book="BTC-USDT", name="order balance"),
        wallet("owner_wallet_added", "USDT/ethereum", a["W4"], "add W4", at(1680), "add W4", active_at=at(3120)),
        mk("region_loss_recovery", {}, at(1740), name="recovery", gen=GEN_2),
        wallet("owner_wallet_confirmed", "USDT/ethereum", a["W4"], "confirm W4", at(1800), "confirm W4", recovery=GEN_2),
        signed("rail_resumed", "resume btc", at(1801), "resume btc", rail="BTC/bitcoin"),
        signed("rail_resumed", "resume eth", at(1801), "resume eth", rail="ETH/ethereum"),
        signed("rail_resumed", "resume usdt 2", at(1801), "resume usdt 2", rail="USDT/ethereum"),
        signed("rail_closing", "closing btc", at(1810), "closing btc", rail="BTC/bitcoin"),
        mk("rail_paused", {"cause": "operator", "nonce": label_hex("nonce pause btc", 32), "operators": [], "rail": "BTC/bitcoin"}, at(1811), name="pause btc"),
        signed("rail_resumed", "resume closing btc", at(1812), "resume closing btc", rail="BTC/bitcoin"),
        wallet("owner_wallet_added", "BTC/bitcoin", a["W5"], "add W5", at(1813), "add W5", active_at=at(3253)),
        wallet("owner_wallet_added", "USDT/ethereum", a["W6"], "add W6", at(1813), "add W6", active_at=at(3253)),
        signed("house_adjusted", "gain", at(1814), "gain", amount="1410", asset="BTC", evidence="the BTC house's network fee, funded from the owner's own wallet", reason="gain") | {"account": house["BTC"]},
        balance(house["BTC"], "BTC", 0, at(1814), name="gain balance"),
        *(deposit_day_tail(a, operators, suspense, lowered) if tail else []),
    ])


def deposit_day_tail(a, operators, suspense, lowered):
    jl = modules()[0]
    suspense_btc = jl.ledger_id("02", "BTC")
    raised = copy.deepcopy(lowered)
    raised["USDT"]["net"] = "250000000"
    btc_lowered = copy.deepcopy(raised)
    btc_lowered["BTC"]["deposit_day"] = "10000"
    usdt = lambda amount, k, label: identity(amount, k, "ethereum", a["deposit A usdt"], TETHER, label)
    day_over = usdt(5000000, 3, "day over")
    btc_over = identity(20000, 0, "bitcoin", a["deposit A btc"], None, "btc day over")
    change = lambda label, time, limits: mk("limits_changed", {"limits": limits, "markets": PILOT_MARKETS, "nonce": label_hex("nonce " + label, 32), "operators": []}, time, name=label)
    return [
        change("raise usdt net", at(2881), raised),
        mk("deposit_credited", {"block": block("eth 20", 26403800), "identity": usdt(60000000, 1, "day credit 1"), "occurrence": 1, "origin": [a["W2"]], "rail": "USDT/ethereum"}, at(2882), SEAT_A, "day credit 1"),
        balance(SEAT_A, "USDT", 106000000, at(2882), name="day credit 1 balance"),
        mk("deposit_credited", {"block": block("eth 21", 26403801), "identity": usdt(40000000, 2, "day credit 2"), "occurrence": 1, "origin": [a["W2"]], "rail": "USDT/ethereum"}, at(2883), SEAT_A, "day credit 2"),
        balance(SEAT_A, "USDT", 146000000, at(2883), name="day credit 2 balance"),
        mk("deposit_suspense", {"asset": "USDT", "block": block("eth 22", 26403802), "identity": day_over, "occurrence": 1, "origin": [a["W2"]], "rail": "USDT/ethereum", "reason": "over_limit"}, at(2884), suspense, "day over"),
        balance(suspense, "USDT", 10000000, at(2884), name="day over balance"),
        mk("suspense_credited", {"evidence": "the owner's own over-limit deposit, credited on the next UTC day", "identity": day_over, "occurrence": 1, "operator": operators[0]}, at(4321), SEAT_A, "day credit out"),
        balance(SEAT_A, "USDT", 151000000, at(4321), name="day credit out balance"),
        balance(suspense, "USDT", 5000000, at(4321), name="day credit out suspense"),
        change("lower btc deposit_day", at(4322), btc_lowered),
        mk("deposit_suspense", {"asset": "BTC", "block": block("btc 20", 870020), "identity": btc_over, "occurrence": 1, "origin": [a["W1"]], "rail": "BTC/bitcoin", "reason": "over_limit"}, at(4323), suspense_btc, "btc day over"),
        balance(suspense_btc, "BTC", 20000, at(4323), name="btc day over balance"),
        change("restore btc deposit_day", at(4324), raised),
    ]


def mainnet_doc(specs):
    jl, _, ed = modules()
    keys = sorted((ed.secret_to_public(bytes.fromhex(s)).hex(), bytes.fromhex(s)) for s in SECRETS)
    seqs = {s["name"]: n for n, s in enumerate(specs, 1) if s.get("name")}
    items, gen, launch_hash, indices = [], GEN_1, "", {}
    tags = dict(jl.MAINNET_TAGS, **jl.ZR_TAGS)
    rails, terms, booked = {}, {}, set()
    for n, spec in enumerate(specs, 1):
        kind = spec["kind"]
        body = resolve(copy.deepcopy(spec["body"]), seqs)
        if not spec.get("legacy"):
            final_form(jl, kind, body, rails, terms, booked)
        if kind == "withdrawal_requested":
            rails[n] = body["rail"]
        if kind in ("deposit_address", "house_address") and "index" not in body and spec.get("form") != "S1":
            ethereum = network_of(body["rail"]).startswith("ethereum")
            if kind == "house_address":
                body["index"] = 0 if ethereum else None
            else:
                if ethereum:
                    indices[network_of(body["rail"])] = indices.get(network_of(body["rail"]), 0) + 1
                body.update(index=indices[network_of(body["rail"])] if ethereum else None, nonce=label_hex(f"nonce deposit {n} {body['rail']} {body['address']}", 32), operators=[])
        if kind == "region_loss_recovery":
            parent = json.loads(items[-1]["line"])
            gen = spec["gen"]
            body = {"orphaned": [], "parent_gen": parent["gen"], "parent_hash": items[-1]["hash"], "parent_seq": parent["seq"]}
        if kind in jl.MAINNET_TAGS or (kind == "deposit_address" and "operators" in body):
            unsigned = {k: v for k, v in body.items() if k != "operators"}
            tag = spec.get("tag", tags[kind])
            bound = b"" if spec.get("old_form") else (spec.get("launch", launch_hash) + spec.get("sign_gen", gen)).encode()
            seat = spec.get("signed_for", spec["account"]).encode() if kind == "deposit_address" else b""
            message = tag + bound + seat + canonical(unsigned).encode()
            default = ([0] if body.get("cause") == "operator" else []) if kind == "rail_paused" else [0, 1]
            body["operators"] = [{"operator": keys[i][0], "signature": ed.sign(keys[i][1], message).hex()} if i in (0, 1) else stranger_signature(message) for i in spec.get("signers", default)]
        if "drop_field" in spec:
            del body[spec["drop_field"]]
        if spec.get("extra_field"):
            body["extra"] = 1
        if "wrong_field" in spec:
            body[spec["wrong_field"]] = [[]]
        record = {"account": spec["account"], "body": body, "fmt": 2, "gen": gen, "kind": kind, "prev": items[-1]["hash"] if items else "0" * 64, "seq": n, "time": spec["time"]}
        line = canonical(record)
        items.append({"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()})
        if kind == "launch":
            launch_hash = items[-1]["hash"]
    name = "a mainnet pilot journal: three mainnet rails under the pilot caps, every spec 1m record kind, and a region-loss recovery"
    return {"operator_secrets": SECRETS, "journals": [{"name": name, "lines": items}]}


def final_form(jl, kind, body, rails, terms, booked):
    """Gives a spec 1m record the plan 1zr form a pilot-rules journal takes (plan 1zr section 4):
    Ethereum receipts carry gas at the attempt's bound, Bitcoin completions and paid-twice
    records null gas, an Ethereum failure's spenders their gas. A record that names its gas, or
    a spec marked legacy, is left as written."""
    if not isinstance(body, dict) or not isinstance(body.get("id"), int):
        return
    rail = rails.get(body["id"], "")
    ethereum = rail.split("/")[-1].startswith("ethereum")
    key = (body["id"], body.get("attempt"))
    if kind == "withdrawal_prepared" and ethereum and isinstance(body.get("tx"), str):
        parsed = jl.ethereum_tx(bytes.fromhex(body["tx"])) if all(c in "0123456789abcdef" for c in body["tx"]) and len(body["tx"]) % 2 == 0 else None
        if parsed is not None:
            terms[key] = (parsed["gas"], parsed["cap"], body.get("txid"))
    elif kind in ("withdrawal_completed", "withdrawal_paid_twice", "attempt_resolved") and "gas" not in body:
        bound = terms.get(key)
        if not ethereum:
            if kind != "attempt_resolved":
                body["gas"] = None
        elif bound is not None:
            body["gas"] = {"effective_price": str(bound[1]), "used": str(bound[0])}
            if kind == "attempt_resolved":
                body["network_fee"] = str(bound[0] * bound[1])
        booked.add(key)
    elif kind == "withdrawal_reopened":
        booked.discard(key)
    elif kind == "withdrawal_failed" and ethereum and isinstance(body.get("proof"), list):
        ours = {t[2]: (a, t) for (i, a), t in terms.items() if i == body["id"]}
        for entry in body["proof"]:
            for spender in entry.get("spenders", []) if isinstance(entry, dict) else []:
                if isinstance(spender, dict) and "gas" not in spender:
                    mine = ours.get(spender.get("txid"))
                    unbooked = mine is not None and (body["id"], mine[0]) not in booked
                    spender["gas"] = {"effective_price": str(mine[1][1]), "used": str(mine[1][0])} if unbooked else None


def render(doc):
    return json.dumps(doc, indent=1, ensure_ascii=False) + "\n"


def find(specs, name):
    return next(i for i, s in enumerate(specs) if s.get("name") == name)


def first_of(specs, kind):
    return next(i for i, s in enumerate(specs) if s["kind"] == kind)


def edit(name, change):
    def step(specs):
        change(specs[find(specs, name)])
    return step


def fields(name, **values):
    return edit(name, lambda s: s["body"].update(values))


def put(name, **values):
    return edit(name, lambda s: s.update(values))


def before(name, *made):
    def step(specs):
        i = find(specs, name)
        specs[i:i] = [copy.deepcopy(m) for m in made]
    return step


def after(name, *made):
    def step(specs):
        i = find(specs, name) + 1
        while i < len(specs) and specs[i]["kind"] == "balance":
            i += 1
        specs[i:i] = [copy.deepcopy(m) for m in made]
    return step


def drop(*names):
    def step(specs):
        specs[:] = [s for s in specs if s.get("name") not in names]
    return step


def mutated(*steps):
    def build():
        specs = mainnet_specs(tail=False)
        for step in steps:
            step(specs)
        return mainnet_doc(specs)
    return build


def tail_mutated(*steps):
    def build():
        specs = mainnet_specs()
        for step in steps:
            step(specs)
        return mainnet_doc(specs)
    return build


def pause(rail, label, cause="node"):
    return mk("rail_paused", {"cause": cause, "nonce": label_hex("nonce " + label, 32), "operators": [], "rail": rail}, at(1500))


def stamped(spec, time):
    return dict(spec, time=time)


def network_of(rail):
    return rail.split("/", 1)[1]


def mainnet_plants():
    a = ADDRESSES
    jl, bech, _ = modules()
    _, program = bech.decode("bc", a["W1"])
    w1_testnet = bech.encode("tb", 0, bytes(program))
    w1_bad = a["W1"][:-1] + ("q" if a["W1"][-1] != "q" else "p")
    p2wsh = bech.encode("bc", 0, hashlib.sha256(b"a script").digest())
    suspense = jl.ledger_id("02", "USDT")
    operator = sorted(modules()[2].secret_to_public(bytes.fromhex(x)).hex() for x in SECRETS)[0]
    usdt_request = lambda name, to, time: [
        mk("withdrawal_requested", {"amount": "1000000", "client_id": 3, "fee": "0", "rail": "USDT/ethereum", "to": to}, time, SEAT_A, name),
        balance(SEAT_A, "USDT", 45000000, time, held=1000000),
    ]
    cancel_terms = {"amount": "0", "attempt": 2, "destination": a["btc house"], "fence": 2, "id": Seq("btc request"), "inputs_or_nonce": SPENT, "kind": "cancel"}
    cancel_tx, cancel_txid = bitcoin_tx([(DEPOSIT_BTC["txid"], 0)], [(a["btc house"], 28000)])
    cancel_prepared = {"attempt": 2, "change": None, "expiry": None, "fence": 2, "id": Seq("btc request"), "kind": "cancel", "network_fee": "2000", "tx": cancel_tx, "txid": cancel_txid}
    bump = mk("attempt_authorized", {"amount": "20000", "attempt": 2, "destination": a["W1"], "fence": 2, "id": Seq("btc request"), "inputs_or_nonce": SPENT, "kind": "bump"}, at(1507), SEAT_A)
    reconciliation = lambda difference: mk("reconciliation", {
        "asset": "BTC", "cut": {"gen": GEN_1, "seq": Seq("btc completed house")}, "difference": str(difference), "final_unjournaled_in": [], "final_unjournaled_out": [],
        "foreign": [], "heights": [{"block": block("btc 3", 870010), "rail": "BTC/bitcoin"}], "holdings": str(8590 + difference), "owed": "8590",
    }, at(1530))
    address_b = mk("deposit_address", {"address": a["deposit B btc"], "rail": "BTC/bitcoin"}, at(1531), SEAT_B)
    stranger_tx, _ = bitcoin_tx([(DEPOSIT_BTC["txid"], 0)], [(a["stranger btc"], 20000), (a["btc house"], 8590)])
    other_input_tx, _ = bitcoin_tx([(label_hex("another coin"), 1)], [(a["W1"], 20000), (a["btc house"], 8590)])
    usdt_more, _ = ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000001))
    usdt_nonce, _ = ethereum_tx(1, TETHER, usdt_transfer(a["W2"], 10000000))
    usdt_chain, _ = ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000000), chain=5)
    resolution = lambda label, occurrence, outcome="paid": signed("attempt_resolved", label, at(1571), attempt=1, block=block("eth 4", 26403760), evidence="the receipt read again", id=Seq("usdt request"), occurrence=occurrence, outcome=outcome) | {"account": SEAT_A}
    reopen_usdt = lambda occurrence: mk("withdrawal_reopened", {"attempt": 1, "id": Seq("usdt request"), "occurrence": occurrence}, at(1571), SEAT_A)
    eth_house = jl.ledger_id("01", "ETH")
    fee = 2400000000000000
    def rebuilt(prepared, others, built):
        def step(specs):
            fields(prepared, tx=built[0], txid=built[1])(specs)
            for name in others:
                fields(name, txid=built[1])(specs)
        return step
    btc_rebuilt = lambda inputs, outputs, **kw: rebuilt("btc prepared", ["btc sent", "btc completed"], bitcoin_tx(inputs, outputs, **kw))
    shaped = lambda **kw: mutated(btc_rebuilt([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["btc house"], 8590)], **kw))
    usdt_rebuilt = lambda **kw: rebuilt("usdt prepared", ["usdt sent"], ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000000), **kw))
    spent_two = sorted([{"txid": DEPOSIT_BTC["txid"], "vout": 0}, {"txid": label_hex("a second coin"), "vout": 0}], key=lambda o: o["txid"])
    two_inputs = [(DEPOSIT_BTC["txid"], 0), (label_hex("a second coin"), 0)]
    two_shaped = lambda **kw: mutated(fields("btc authorized", inputs_or_nonce=spent_two), btc_rebuilt(two_inputs, [(a["W1"], 20000), (a["btc house"], 8590)], **kw))
    btc_auth = lambda attempt, kind, inputs, destination=None, amount="20000": mk("attempt_authorized", {"amount": amount if kind != "cancel" else "0", "attempt": attempt, "destination": destination or (a["btc house"] if kind == "cancel" else a["W1"]), "fence": 2, "id": Seq("btc request"), "inputs_or_nonce": inputs, "kind": kind}, at(1507), SEAT_A)
    usdt_auth = lambda attempt, kind, nonce: mk("attempt_authorized", {"amount": "0" if kind == "cancel" else "10000000", "attempt": attempt, "destination": a["eth house"] if kind == "cancel" else a["W2"], "fence": 3, "id": Seq("usdt request"), "inputs_or_nonce": nonce, "kind": kind}, at(1543), SEAT_A)
    usdt_send_2, usdt_send_2_id = ethereum_tx(1, TETHER, usdt_transfer(a["W2"], 10000000))
    usdt_bump_2, usdt_bump_2_id = ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000000), cap=50 * 10**9)
    usdt_prepared = lambda attempt, kind, tx, txid, network_fee: mk("withdrawal_prepared", {"attempt": attempt, "change": None, "expiry": None, "fence": 3, "id": Seq("usdt request"), "kind": kind, "network_fee": str(network_fee), "tx": tx, "txid": txid}, at(1543), SEAT_A)
    btc_negative = lambda after_name: mk("reconciliation", {
        "asset": "BTC", "cut": {"gen": GEN_1, "seq": Seq(after_name)}, "difference": "-1", "final_unjournaled_in": [], "final_unjournaled_out": [],
        "foreign": [], "heights": [{"block": block("btc 3", 870010), "rail": "BTC/bitcoin"}], "holdings": "29999", "owed": "30000",
    }, at(1507))
    lowered_net = copy.deepcopy(PILOT_FIVE_LIMITS)
    lowered_net["BTC"]["exchange_day"] = "40000"
    lowered_net["USDT"]["net"] = "35000000"
    lower_net = mk("limits_changed", {"limits": lowered_net, "markets": PILOT_MARKETS, "nonce": label_hex("nonce lower net", 32), "operators": []}, at(1584))
    stopped_on_open = mk("deposit_suspense", {"asset": "USDT", "block": block("eth 6", 26403770), "identity": identity(1000000, 5, "ethereum", a["deposit A usdt"], TETHER, "deposit usdt on an open rail"), "occurrence": 1, "origin": [a["W2"]], "rail": "USDT/ethereum", "reason": "rail_stopped"}, at(1581), suspense)
    enrol_c = signed("pilot_account_enrolled", "enrol C", at(1741), account=NOT_ENROLLED, seat="maker")
    add_w6 = wallet("owner_wallet_added", "USDT/ethereum", eth_address("owner wallet 7"), "add W7", at(1741), active_at=at(3181))
    w5_testnet = bech.encode("tb", 0, bytes(bech.decode("bc", a["W5"])[1]))
    w5_regtest = bech.encode("bcrt", 0, bytes(bech.decode("bc", a["W5"])[1]))
    w5_bad = a["W5"][:-1] + ("q" if a["W5"][-1] != "q" else "p")
    address_b_usdt = lambda time: mk("deposit_address", {"address": eth_address("deposit B usdt"), "rail": "USDT/ethereum"}, time, SEAT_B)
    credit_and_removal = lambda rail_label, account, rail, to, token, origin, amount, before_balance, time, asset, reserved=0: [
        mk("deposit_credited", {"block": block(rail_label, 26403777), "identity": identity(amount, 9, network_of(rail), to, token, rail_label), "occurrence": 1, "origin": [origin], "rail": rail}, time, account),
        balance(account, asset, before_balance + amount, time, reserved=reserved),
        mk("deposit_removed", {"identity": identity(amount, 9, network_of(rail), to, token, rail_label), "occurrence": 1}, time, account),
        balance(account, asset, before_balance, time, reserved=reserved),
    ]
    btc_resolution = [drop("btc completed"), before("btc completed balance", pause("BTC/bitcoin", "pause btc uncertain", "uncertain_send"), signed("attempt_resolved", "resolve btc", at(1530), attempt=1, block=block("btc 2", 870007), evidence="a Bitcoin receipt", id=Seq("btc request"), occurrence=1, outcome="paid") | {"account": SEAT_A})]
    usdt_bump_tx, usdt_bump_txid = ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000000), cap=50 * 10**9)
    unknown_credit = [
        mk("suspense_credited", {"evidence": "a stranger's deposit", "identity": STRANGER_USDT, "occurrence": 1, "operator": operator}, at(1591), SEAT_A),
        balance(SEAT_A, "USDT", 51000000, at(1591)),
        balance(suspense, "USDT", 0, at(1591)),
    ]
    not_paid = [
        fields("resolved", outcome="not_paid"), drop("resolved balance", "credit out"),
        lambda specs: specs.__delitem__(find(specs, "credit out suspense") - 1), drop("credit out suspense"),
        fields("stopped out balance", held="10000000"),
    ]
    paid_house = lambda value, name=None: balance(eth_house, "ETH", value, at(1571), name=name)
    usdt_cancel = lambda nonce: ethereum_tx(nonce, a["eth house"], b"")
    resolved_1 = {"attempt": 1, "spenders": [{"block": block("eth 4", 26403760), "gas": None, "txid": ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000000))[1]}]}
    eth_proof = lambda attempt, txid: {"attempt": attempt, "spenders": [{"block": block(f"eth spend {attempt}", 26403800 + attempt), "txid": txid}]}
    send_2 = [usdt_auth(2, "send", 1), usdt_prepared(2, "send", usdt_send_2, usdt_send_2_id, fee), mk("withdrawal_broadcast", {"attempt": 2, "id": Seq("usdt request"), "reason": None, "result": "broadcast"}, at(1586), SEAT_A), mk("withdrawal_sent", {"attempt": 2, "id": Seq("usdt request"), "txid": usdt_send_2_id}, at(1586), SEAT_A, "sent 2")]
    reopened_1 = [reopen_usdt(1), paid_house(0)]
    resolve = lambda attempt, occurrence, house: [signed("attempt_resolved", f"resolve {attempt} {occurrence}", at(1588), attempt=attempt, block=block("eth 9", 26403790), evidence="read again", id=Seq("usdt request"), occurrence=occurrence, outcome="not_paid") | {"account": SEAT_A}, paid_house(house)]
    cancel_0, cancel_0_id = usdt_cancel(0)
    cancel_1, cancel_1_id = usdt_cancel(1)
    eth_cancels = [usdt_auth(3, "cancel", 0), usdt_prepared(3, "cancel", cancel_0, cancel_0_id, fee), usdt_auth(4, "cancel", 1), usdt_prepared(4, "cancel", cancel_1, cancel_1_id, fee)]
    usdt_failed = lambda proof, network_fee: mk("withdrawal_failed", {"id": Seq("usdt request"), "network_fee": str(network_fee), "occurrence": 1, "proof": proof}, at(1589), SEAT_A)
    btc_failed = lambda attempts: [
        mk("withdrawal_failed", {"id": Seq("btc request"), "network_fee": "0", "occurrence": 1, "proof": [{"attempt": n, "spenders": [{"block": block("btc spend", 870008), "txid": label_hex("a spend not ours")}]} for n in attempts]}, at(1508), SEAT_A),
    ]
    btc_without_completion = drop("btc completed", "btc completed balance", "btc completed house", "order", "order balance", "gain", "gain balance")
    usdt_reconciliation = lambda cut: mk("reconciliation", {
        "asset": "USDT", "cut": {"gen": GEN_1, "seq": Seq(cut)}, "difference": "0", "final_unjournaled_in": [], "final_unjournaled_out": [{"amount": "10000000", "attempt": 1, "id": Seq("usdt request")}],
        "foreign": [], "heights": [{"block": block("eth 10", 26403795), "rail": "USDT/ethereum"}], "holdings": "40000000", "owed": "50000000",
    }, at(1572))
    eth_reconciliation = lambda cut, owed: mk("reconciliation", {
        "asset": "ETH", "cut": {"gen": GEN_1, "seq": Seq(cut)}, "difference": str(fee - owed), "final_unjournaled_in": [], "final_unjournaled_out": [{"amount": str(fee), "attempt": 1, "id": Seq("usdt request")}],
        "foreign": [], "heights": [{"block": block("eth 10", 26403795), "rail": "ETH/ethereum"}], "holdings": "0", "owed": str(owed),
    }, at(1572))
    reopen_paid = [reopen_usdt(1), balance(SEAT_A, "USDT", 35000000, at(1571), held=10000000), paid_house(0, "reopened house")]
    paid_reopened = [after("resolved", *reopen_paid), drop("credit out"), lambda specs: specs.__delitem__(find(specs, "credit out suspense") - 1), drop("credit out suspense"), fields("stopped out balance", held="10000000")]
    btc_house_2 = house_address("BTC/bitcoin", btc_address("btc house 2"), at(1741))
    btc_txid = bitcoin_tx([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["btc house"], 8590)])[1]
    usdt_txid = ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000000))[1]
    btc_request_2 = lambda time, available, held: [
        mk("withdrawal_requested", {"amount": "10000", "client_id": 3, "fee": "0", "rail": "BTC/bitcoin", "to": a["W1"]}, time, SEAT_A, "btc request 2"),
        balance(SEAT_A, "BTC", available, time, held=held),
    ]
    btc_auth_2 = lambda time: mk("attempt_authorized", {"amount": "10000", "attempt": 1, "destination": a["W1"], "fence": 2, "id": Seq("btc request 2"), "inputs_or_nonce": SPENT, "kind": "send"}, time, SEAT_A)
    only_authorized = [btc_without_completion, drop("btc prepared", "btc broadcast", "btc sent")]
    usdt_request_n = lambda n, client, available, held: [
        mk("withdrawal_requested", {"amount": "1000000", "client_id": client, "fee": "0", "rail": "USDT/ethereum", "to": a["W2"]}, at(1813), SEAT_A, f"usdt request {n}"),
        balance(SEAT_A, "USDT", available, at(1813), held=held),
    ]
    usdt_auth_n = lambda n, nonce: mk("attempt_authorized", {"amount": "1000000", "attempt": 1, "destination": a["W2"], "fence": 3, "id": Seq(f"usdt request {n}"), "inputs_or_nonce": nonce, "kind": "send"}, at(1813), SEAT_A)
    usdt_tx_2, usdt_txid_2 = ethereum_tx(1, TETHER, usdt_transfer(a["W2"], 1000000))
    usdt_prepared_n = mk("withdrawal_prepared", {"attempt": 1, "change": None, "expiry": None, "fence": 3, "id": Seq("usdt request 2"), "kind": "send", "network_fee": str(fee), "tx": usdt_tx_2, "txid": usdt_txid_2}, at(1813), SEAT_A)
    btc_send_2_tx, btc_send_2_txid = bitcoin_tx([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["btc house"], 8590)])
    btc_bump_tx, btc_bump_txid = bitcoin_tx([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["btc house"], 8000)])
    btc_prepared_2 = lambda kind, tx, txid, network_fee: mk("withdrawal_prepared", {"attempt": 2, "change": 1, "expiry": None, "fence": 2, "id": Seq("btc request"), "kind": kind, "network_fee": str(network_fee), "tx": tx, "txid": txid}, at(1507), SEAT_A)
    removal_w1 = wallet("owner_wallet_removed", "BTC/bitcoin", a["W1"], "remove W1", at(1506))
    own_btc = identity(10000, 1, "bitcoin", a["deposit A btc"], None, "unused")
    own_btc["txid"] = btc_txid
    own_usdt = identity(1000000, 1, "ethereum", a["deposit A usdt"], TETHER, "unused")
    own_usdt["txid"] = usdt_txid
    broadcast_1 = lambda result: mk("withdrawal_broadcast", {"attempt": 1, "id": Seq("btc request"), "reason": None, "result": result}, at(1507), SEAT_A)
    btc_house_ledger = jl.ledger_id("01", "BTC")
    btc_suspense = jl.ledger_id("02", "BTC")
    own_change = identity(8590, 1, "bitcoin", a["btc house"], None, "unused")
    own_change["txid"] = btc_txid
    cancel_out = identity(28000, 0, "bitcoin", a["btc house"], None, "unused")
    cancel_out["txid"] = cancel_txid
    house_funding = lambda ident, time: [
        mk("house_funded", {"asset": "BTC", "block": block("btc own house", 870009), "identity": ident, "occurrence": 1, "rail": "BTC/bitcoin"}, time, btc_house_ledger),
        balance(btc_house_ledger, "BTC", int(ident["amount"]) - 1410, time),
        mk("deposit_removed", {"identity": ident, "occurrence": 1}, time, btc_house_ledger),
        balance(btc_house_ledger, "BTC", -1410, time),
    ]
    house_funding_before = lambda ident, time: [
        mk("house_funded", {"asset": "BTC", "block": block("btc own house", 870009), "identity": ident, "occurrence": 1, "rail": "BTC/bitcoin"}, time, btc_house_ledger),
        balance(btc_house_ledger, "BTC", int(ident["amount"]), time),
        mk("deposit_removed", {"identity": ident, "occurrence": 1}, time, btc_house_ledger),
        balance(btc_house_ledger, "BTC", 0, time),
    ]
    no_address = lambda reason, amount, owner, account: [
        mk(reason[0], dict({"block": block("btc no address " + reason[1], 870003), "identity": identity(amount, 2, "bitcoin", a["deposit A btc"], None, "no address " + reason[1]), "occurrence": 1, "origin": [None, a["W1"]], "rail": "BTC/bitcoin"}, **reason[2]), at(1501), account),
        balance(account, "BTC", owner + amount, at(1501)),
        mk("deposit_removed", {"identity": identity(amount, 2, "bitcoin", a["deposit A btc"], None, "no address " + reason[1]), "occurrence": 1}, at(1501), account),
        balance(account, "BTC", owner, at(1501)),
    ]
    early_request = [
        mk("withdrawal_requested", {"amount": "1000000", "client_id": 3, "fee": "0", "rail": "USDT/ethereum", "to": a["W2"]}, at(1541), SEAT_A, "early request"),
        balance(SEAT_A, "USDT", 34000000, at(1541), held=11000000),
    ]
    early_auth = lambda nonce: mk("attempt_authorized", {"amount": "1000000", "attempt": 1, "destination": a["W2"], "fence": 3, "id": Seq("early request"), "inputs_or_nonce": nonce, "kind": "send"}, at(1541), SEAT_A)
    early_house = house_address("USDT/ethereum", a["eth house"], at(1541), "early house")
    dead_nonce = [
        mk("withdrawal_requested", {"amount": "1000000", "client_id": 4, "fee": "0", "rail": "USDT/ethereum", "to": a["W2"]}, at(1586), SEAT_A, "dead nonce request"),
        balance(SEAT_A, "USDT", 35000000, at(1586), held=11000000),
        mk("attempt_authorized", {"amount": "1000000", "attempt": 1, "destination": a["W2"], "fence": 3, "id": Seq("dead nonce request"), "inputs_or_nonce": 0, "kind": "send"}, at(1586), SEAT_A),
    ]
    def end_at(name):
        def step(specs):
            del specs[find(specs, name) + 1:]
        return step
    no_early_house = drop("house usdt", "house eth")
    btc_spend = lambda txid: [{"block": block("btc spend", 870008), "txid": txid}]
    btc_fail = lambda occurrence, txid, network_fee, name=None, attempts=(1,): mk("withdrawal_failed", {"id": Seq("btc request"), "network_fee": str(network_fee), "occurrence": occurrence, "proof": [{"attempt": n, "spenders": btc_spend(txid)} for n in attempts]}, at(1508), SEAT_A, name)
    stranger_spend = label_hex("a spend not ours")
    tail = lambda spec: dict(spec, name="tail")
    ambiguous = [btc_without_completion, after("btc sent", btc_fail(1, stranger_spend, 0, "ambiguous"))]
    cancel_at = lambda attempt: [mk("attempt_authorized", dict(cancel_terms, attempt=attempt), at(1507), SEAT_A), mk("withdrawal_prepared", dict(cancel_prepared, attempt=attempt), at(1507), SEAT_A)]
    btc_cancel = cancel_at(2)
    cancel_from_ambiguous = [mk("attempt_authorized", dict(cancel_terms, attempt=2), at(1508), SEAT_A), mk("withdrawal_prepared", dict(cancel_prepared, attempt=2), at(1508), SEAT_A)]
    ambiguous_bump = [btc_without_completion, after("btc sent", bump, btc_fail(1, stranger_spend, 0, "ambiguous", attempts=(1, 2)))]
    bump_recovered = mk("withdrawal_prepared", {"attempt": 2, "change": 1, "expiry": None, "fence": 2, "id": Seq("btc request"), "kind": "bump", "network_fee": "2000", "tx": btc_bump_tx, "txid": btc_bump_txid}, at(1509), SEAT_A)
    btc_resolved = lambda outcome, signers=None: dict(signed("attempt_resolved", "resolve ambiguous " + outcome, at(1509), attempt=1, block=block("btc read", 870009), evidence="both operators read the chain", id=Seq("btc request"), occurrence=1, outcome=outcome), account=SEAT_A, **({} if signers is None else {"signers": signers}))
    released = lambda network_fee, time=at(1509): [balance(SEAT_A, "BTC", 30000, time), tail(balance(btc_house_ledger, "BTC", -network_fee, time))] if network_fee else [tail(balance(SEAT_A, "BTC", 30000, time))]
    relating = lambda attempts=(1,): [btc_fail(1, cancel_txid, 2000, attempts=attempts), balance(SEAT_A, "BTC", 30000, at(1508)), balance(btc_house_ledger, "BTC", -2000, at(1508))]
    reopened_paid = [mk("withdrawal_reopened", {"attempt": 1, "id": Seq("btc request"), "occurrence": 1}, at(1531), SEAT_A), balance(SEAT_A, "BTC", 10000, at(1531), held=20000), balance(btc_house_ledger, "BTC", 0, at(1531))]
    ambiguity = "from ambiguous only a failure whose proof relates to our own attempts is taken"
    not_paid_ambiguous = "an ambiguous withdrawal is refunded only by a failure that relates: cancel its live attempts"
    house_check = "an Ethereum authorization has a journaled house address on its network"
    refused = {
        "an Ethereum authorization before any network house address": (mutated(no_early_house, after("usdt authorized", early_house), end_at("early house")), house_check),
        "two Ethereum authorizations at the same nonce before any network house address": (mutated(no_early_house, before("usdt authorized", *early_request), after("usdt authorized", early_auth(0), early_house), end_at("early house")), house_check),
        "a mainnet launch that also names a test rail": (mutated(edit("launch", lambda s: s["body"]["rails"].insert(1, {"minimum": "10000", "rail": "BTC/bitcoin-regtest", "token": None}))), "rails are all mainnet or none"),
        "a faucet credit in a mainnet journal": (mutated(after("enrol A", mk("faucet_credit", {"credits": [{"amount": "10000000", "asset": "BTC"}, {"amount": "10000000000", "asset": "USDT"}], "day": 20412}, at(1), SEAT_A))), "no faucet_credit in a mainnet journal", ["covers the faucet's credit", "the block of faucet_credit has a balance"]),
        "a house address with no signature": (mutated(put("house eth", signers=[])), "house_address.operators has its type and grammar"),
        "a house address signed by one operator": (mutated(put("house eth", signers=[1])), "house_address.operators has its type and grammar"),
        "a house address signed before a recovery, submitted after it": (mutated(after("recovery", dict(btc_house_2, sign_gen=GEN_1))), "each house_address signature verifies"),
        "a house address signed over an owner wallet's tag": (mutated(put("house eth", tag=b"fbx-owner-wallet-added-v1")), "each house_address signature verifies"),
        "a Bitcoin second send on other coins while attempt 1 is sent": (mutated(after("btc sent", btc_auth(2, "send", [{"txid": label_hex("another coin"), "vout": 1}]))), "an authorized attempt conflicts with every live earlier attempt"),
        "a Bitcoin preparation after its destination wallet's removal": (mutated(after("btc authorized", removal_w1)), "a mainnet withdrawal_prepared's destination is an active owner wallet at its time"),
        "an Ethereum second send at a new nonce while attempt 1 is sent": (mutated(after("usdt sent", usdt_auth(2, "send", 1))), "an authorized attempt conflicts with every live earlier attempt", ["the resolved attempt is live and every other live attempt"]),
        "a Bitcoin send that skips an authorized attempt never prepared": (mutated(
            fields("btc authorized", inputs_or_nonce=spent_two), btc_rebuilt(two_inputs, [(a["W1"], 20000), (a["btc house"], 8590)]),
            after("btc sent", btc_auth(2, "bump", sorted([[o for o in spent_two if o["txid"] != DEPOSIT_BTC["txid"]][0], {"txid": label_hex("a third coin"), "vout": 0}], key=lambda o: o["txid"])), btc_auth(3, "send", SPENT)),
        ), "an authorized attempt conflicts with every live earlier attempt"),
        "an Ethereum send while an authorized attempt never prepared is live": (mutated(*not_paid, after("stopped out", usdt_auth(2, "send", 1), usdt_auth(3, "send", 2))), "an authorized attempt conflicts with every live earlier attempt"),
        "an Ethereum send reusing a dead nonce": (mutated(*not_paid, after("stopped out", usdt_auth(2, "send", 0))), "an authorized attempt conflicts with every live earlier attempt", [jl.ZR["above"]]),
        "an Ethereum bump at a dead nonce": (mutated(*not_paid, after("stopped out", usdt_auth(2, "bump", 0))), "an authorized attempt conflicts with every live earlier attempt"),
        "a Bitcoin failure whose proof misses an authorized attempt never prepared": (mutated(btc_without_completion, after("btc sent", btc_auth(2, "bump", SPENT), *btc_failed([1]))), "a mainnet failure's proof names every live authorized send and bump"),
        "an Ethereum failure whose proof names a dead attempt": (mutated(*not_paid, after("stopped out", *send_2[:2], usdt_auth(3, "cancel", 1), usdt_prepared(3, "cancel", cancel_1, cancel_1_id, fee), usdt_failed([eth_proof(1, cancel_1_id), eth_proof(2, cancel_1_id)], fee), balance(SEAT_A, "USDT", 46000000, at(1589)), paid_house(-2 * fee))), ZR_NAMES["killed"], [ZR_NAMES["once"], "a format-2 balance record is caused by the record before it", "the balance is the one before plus its cause's move"]),
        "a resolution of a revived attempt while a later nonce is live": (mutated(*not_paid, after("stopped out", *send_2, *reopened_1, pause("USDT/ethereum", "pause k", "uncertain_send"), *resolve(1, 2, -fee))), "the resolved attempt is live and every other live attempt of the withdrawal has its nonce"),
        "a resolution of the later attempt while a revived nonce is live": (mutated(*not_paid, after("stopped out", *send_2, *reopened_1, pause("USDT/ethereum", "pause k", "uncertain_send"), *resolve(2, 1, -fee))), "the resolved attempt is live and every other live attempt of the withdrawal has its nonce"),
        "a resolution of a revived attempt after a recovery between the send and the reopening": (mutated(*not_paid, after("stopped out", *send_2, mk("region_loss_recovery", {}, at(1587), gen=label_hex("mainnet generation 3", 32)), *reopened_1, *resolve(1, 2, -fee))), "the resolved attempt is live and every other live attempt of the withdrawal has its nonce"),
        "a reconciliation listing an attempt resolved at its cut but reopened afterward": (mutated(*not_paid, after("resolved house", reopen_usdt(1), paid_house(0, "reopened house"), eth_reconciliation("resolved house", -fee))), "no out entry names an attempt a live resolution names", ["no out entry names an attempt whose gas a record live at the cut had booked"]),
        "different Ethereum house addresses across rails": (mutated(fields("house eth", address=eth_address("another house"))), "one house address per Ethereum network", [jl.ZR["signer"]]),
        "a USDT reconciliation listing the principal of an attempt a live paid resolution names": (mutated(after("resolved", usdt_reconciliation("resolved house"))), "no out entry names an attempt a live resolution names"),
        "a reconciliation listing an attempt a live paid resolution names": (mutated(after("resolved", eth_reconciliation("resolved house", -fee))), "no out entry names an attempt a live resolution names", ["no out entry names an attempt whose gas a record live at the cut had booked"]),
        "a reconciliation listing an attempt a live not_paid resolution names": (mutated(*not_paid, after("resolved", eth_reconciliation("resolved house", -fee))), "no out entry names an attempt a live resolution names", ["no out entry names an attempt whose gas a record live at the cut had booked"]),
        "a paid resolution's balance off by one": (mutated(fields("resolved balance", available="35000001")), "the balance is the one before plus its cause's move"),
        "a not_paid resolution's balance off by one": (mutated(*not_paid, fields("resolved house", available=str(1 - fee))), "the balance is the one before plus its cause's move"),
        "a reopened not_paid resolution's balance off by one": (mutated(*not_paid, after("resolved", reopen_usdt(1), paid_house(1))), "the balance is the one before plus its cause's move", [ZR_NAMES["reopen"]]),
        "a reopened paid resolution's balance off by one": (mutated(*paid_reopened, fields("reopened house", available="1")), "the balance is the one before plus its cause's move", [ZR_NAMES["reopen"]]),
        "an EIP-1559 preparation whose priority fee is above its max fee": (mutated(usdt_rebuilt(tip=41 * 10**9)), "authorization's terms (spec 1m section 2) (tx is not one whole", ["network_fee is gas used times effective price, within the bound"]),
        "an EIP-1559 preparation with a gas limit below 21,000": (mutated(usdt_rebuilt(gas=20999)), "authorization's terms (spec 1m section 2) (tx is not one whole", ["network_fee is gas used times effective price, within the bound"]),
        "a second resolution while a not_paid one is live": (mutated(*not_paid, after("resolved", signed("attempt_resolved", "resolved again", at(1571), attempt=1, block=block("eth 4", 26403760), evidence="read again", id=Seq("usdt request"), occurrence=2, outcome="not_paid") | {"account": SEAT_A}, paid_house(-2 * fee))), "no second resolution while one of the attempt is live", ["the resolved attempt is live and every other live attempt", "an attempt has at most one live completion, paid-twice record, resolution or failed execution"]),
        "a Bitcoin authorization on a coin a prepared attempt of another withdrawal holds": (mutated(after("btc sent", *btc_request_2(at(1507), 0, 30000), btc_auth_2(at(1507))), fields("btc completed balance", available="0", held="10000"), drop("order", "order balance")), "an authorized attempt reserves no outpoint or nonce that a live or reserved attempt of another withdrawal"),
        "a Bitcoin authorization on a coin an authorized, never prepared attempt of another withdrawal holds": (mutated(*only_authorized, after("btc authorized", *btc_request_2(at(1506), 0, 30000), btc_auth_2(at(1506)))), "an authorized attempt reserves no outpoint or nonce that a live or reserved attempt of another withdrawal"),
        "an Ethereum authorization at a nonce a prepared attempt of another withdrawal holds": (mutated(after("add W6", *usdt_request_n(2, 3, 45000000, 1000000), usdt_auth_n(2, 1), usdt_prepared_n, *usdt_request_n(3, 4, 44000000, 2000000), usdt_auth_n(3, 1))), jl.ZR["per_sender"]),
        "an Ethereum authorization at a nonce an authorized, never prepared attempt of another withdrawal holds": (mutated(after("add W6", *usdt_request_n(2, 3, 45000000, 1000000), usdt_auth_n(2, 1), *usdt_request_n(3, 4, 44000000, 2000000), usdt_auth_n(3, 1))), jl.ZR["per_sender"]),
        "an Ethereum authorization at a nonce a live not_paid resolution's receipt used": (mutated(*not_paid, after("stopped out balance", *dead_nonce)), jl.ZR["per_sender"], [jl.ZR["above"]]),
        "an Ethereum authorization at a nonce a reopened not_paid resolution's receipt used after a failure": (mutated(
            *not_paid,
            after("stopped out",
                *send_2[:2],
                usdt_auth(3, "cancel", 1),
                usdt_prepared(3, "cancel", cancel_1, cancel_1_id, fee),
                usdt_failed([resolved_1, eth_proof(2, cancel_1_id)], fee),
                balance(SEAT_A, "USDT", 46000000, at(1589)),
                paid_house(-2 * fee),
                reopen_usdt(1),
                paid_house(-fee, "revived house"),
                mk("withdrawal_requested", {"amount": "1000000", "client_id": 4, "fee": "0", "rail": "USDT/ethereum", "to": a["W2"]}, at(1586), SEAT_A, "revived nonce request"),
                balance(SEAT_A, "USDT", 45000000, at(1586), held=1000000),
                mk("attempt_authorized", {"amount": "1000000", "attempt": 1, "destination": a["W2"], "fence": 3, "id": Seq("revived nonce request"), "inputs_or_nonce": 0, "kind": "send"}, at(1586), SEAT_A),
            ),
        ), jl.ZR["revived"], [jl.ZR["above"]]),
        "a failure from requested whose proof does not name its authorized send": (mutated(*only_authorized, after("btc authorized", *btc_failed([2]))), "a mainnet failure's proof names every live authorized send and bump"),
        "a failure from requested whose proof names the cancel, not the authorized send": (mutated(*only_authorized, after("btc authorized", mk("attempt_authorized", cancel_terms, at(1507), SEAT_A), *btc_failed([2]))), "a mainnet failure's proof names every live authorized send and bump"),
        "a send prepared from requested at attempt 2": (mutated(*only_authorized, after("btc authorized", btc_auth(2, "send", SPENT), btc_prepared_2("send", btc_send_2_tx, btc_send_2_txid, 1410))), "withdrawal_prepared from requested (a send, attempt 1, or a cancel over an earlier authorized attempt)", ["attempt_authorized follows the withdrawal_prepared state machine"]),
        "a bump prepared from sending before any broadcast result": (mutated(after("btc prepared", btc_auth(2, "bump", SPENT), btc_prepared_2("bump", btc_bump_tx, btc_bump_txid, 2000)), drop("btc sent")), "withdrawal_prepared from requested (a send, attempt 1, or a cancel over an earlier authorized attempt)", ["attempt_authorized follows the withdrawal_prepared state machine"]),
        "a credit of our own prepared transaction's output": (mutated(after("btc completed",
            mk("deposit_credited", {"block": block("btc own", 870008), "identity": own_btc, "occurrence": 1, "origin": [a["W1"]], "rail": "BTC/bitcoin"}, at(1530), SEAT_A), balance(SEAT_A, "BTC", 20000, at(1530)),
            mk("deposit_removed", {"identity": own_btc, "occurrence": 1}, at(1530), SEAT_A), balance(SEAT_A, "BTC", 10000, at(1530)))), "our own change is not a deposit"),
        "a suspense entry of our own prepared transaction's output": (mutated(after("credit out",
            mk("deposit_suspense", {"asset": "USDT", "block": block("eth own", 26403799), "identity": own_usdt, "occurrence": 1, "origin": [a["stranger eth"]], "rail": "USDT/ethereum", "reason": "unknown_origin"}, at(1591), suspense), balance(suspense, "USDT", 6000000, at(1591)),
            mk("deposit_removed", {"identity": own_usdt, "occurrence": 1}, at(1591), suspense), balance(suspense, "USDT", 5000000, at(1591)))), "our own change is not a deposit"),
        "a second withdrawal_broadcast with the attempt's newest result": (mutated(after("btc broadcast", broadcast_1("broadcast"))), "a mainnet withdrawal_broadcast changes its attempt's result"),
        "own Bitcoin change journaled as house funding": (mutated(after("btc completed", *house_funding(own_change, at(1530)))), "our own change is not a deposit"),
        "a cancel's output to the house journaled as house funding": (mutated(*only_authorized, after("btc authorized", removal_w1, mk("attempt_authorized", cancel_terms, at(1507), SEAT_A), mk("withdrawal_prepared", cancel_prepared, at(1507), SEAT_A), *house_funding_before(cancel_out, at(1508)))), "our own change is not a deposit"),
        "a credit whose origin holds an input with no address": (mutated(after("credit btc", *no_address(("deposit_credited", "credit", {}), 10000, 30000, SEAT_A))), "a mainnet deposit whose origin holds null, an input that pays from no address, is never credited"),
        "an over_limit entry whose origin holds an input with no address": (mutated(after("credit btc", *no_address(("deposit_suspense", "over", {"asset": "BTC", "reason": "over_limit"}), 70000, 0, btc_suspense))), "a mainnet over_limit entry comes from an active owner-inventory origin"),
        "a null origin on an Ethereum rail": (mutated(fields("unknown", origin=[None])), "an Ethereum deposit's origin is its one Transfer log's from, an address, never null"),
        "a launch whose USDT net is null": (mutated(edit("launch", lambda s: s["body"]["limits"]["USDT"].update(net=None))), jl.ZS["launch"]),
        "a launch whose BTC day is 1 above the pilot's 1,800,000 satoshis": (mutated(edit("launch", lambda s: s["body"]["limits"]["BTC"].update(day="1800001"))), jl.ZS["launch"]),
        "a launch whose BTC net is 1 below the pilot's 90,000 satoshis": (mutated(edit("launch", lambda s: s["body"]["limits"]["BTC"].update(net="89999"))), jl.ZS["launch"]),
        "a launch whose BTC deposit_day is 1 below the pilot's 180,000 satoshis": (mutated(edit("launch", lambda s: s["body"]["limits"]["BTC"].update(deposit_day="179999"))), jl.ZS["launch"]),
        "a mainnet launch with the four keys": (mutated(edit("launch", lambda s: s["body"].update(limits=PILOT_LIMITS))), jl.ZS["five"]),
        "a Bitcoin change output paying a stranger": (mutated(btc_rebuilt([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["stranger btc"], 8590)])), "the change output does not pay a house address of the rail"),
        "a Bitcoin change output paying an inventory address": (mutated(btc_rebuilt([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["W3"], 8590)])), "the change output does not pay a house address of the rail"),
        "a withdrawal cancelled after an authorization": (mutated(after("btc authorized", mk("withdrawal_cancelled", {"id": Seq("btc request")}, at(1506), SEAT_A), balance(SEAT_A, "BTC", 30000, at(1506))), drop("btc prepared", "btc broadcast", "btc sent", "btc completed", "btc completed balance", "btc completed house", "gain", "gain balance"), fields("order balance", available="20000")), "a mainnet withdrawal with an authorized attempt is never cancelled"),
        "an Ethereum cancel at another nonce": (mutated(after("usdt sent", usdt_auth(2, "cancel", 1))), "an authorized attempt conflicts with every live earlier attempt", ["the resolved attempt is live and every other live attempt"]),
        "an Ethereum bump at another nonce": (mutated(after("usdt sent", usdt_auth(2, "bump", 1))), "an authorized attempt conflicts with every live earlier attempt", ["the resolved attempt is live and every other live attempt"]),
        "a Bitcoin cancel spending other coins": (mutated(after("btc sent", btc_auth(2, "cancel", [{"txid": label_hex("another coin"), "vout": 1}]))), "an authorized attempt conflicts with every live earlier attempt"),
        "a Bitcoin bump spending other coins": (mutated(after("btc sent", btc_auth(2, "bump", [{"txid": label_hex("another coin"), "vout": 1}]))), "an authorized attempt conflicts with every live earlier attempt"),
        "a Bitcoin cancel that conflicts with the send but not with a bump between them": (mutated(
            fields("btc authorized", inputs_or_nonce=spent_two), btc_rebuilt(two_inputs, [(a["W1"], 20000), (a["btc house"], 8590)]),
            after("btc sent", btc_auth(2, "bump", [o for o in spent_two if o["txid"] != DEPOSIT_BTC["txid"]]), btc_auth(3, "cancel", SPENT)),
        ), "an authorized attempt conflicts with every live earlier attempt"),
        "a Bitcoin preparation with another txid": (mutated(fields("btc prepared", txid=label_hex("not this transaction")), fields("btc sent", txid=label_hex("not this transaction")), fields("btc completed", txid=label_hex("not this transaction"))), "txid is computed from its tx"),
        "an Ethereum preparation with another txid": (mutated(fields("usdt prepared", txid=label_hex("not this transaction")), fields("usdt sent", txid=label_hex("not this transaction"))), "txid is computed from its tx"),
        "an Ethereum preparation whose network_fee is off by one wei": (mutated(fields("usdt prepared", network_fee=str(fee + 1)), fields("resolved house", available=str(-fee - 1))), "network_fee is its tx's gas limit times its max fee per gas", ["the balance is the one before plus its cause's move"]),
        "a resolution on a rail that is not paused": (mutated(drop("pause uncertain", "stopped", "stopped balance", "stopped out", "stopped out balance", "stopped out suspense", "resume usdt"), fields("credit out balance", available="45000000")), "an attempt is resolved only while its rail is paused"),
        "a reopening that names no resolution": (mutated(before("pause uncertain", reopen_usdt(1))), "withdrawal_reopened names a live completion from completed, a live resolution or a live failed execution"),
        "a reopening of a resolution with the wrong occurrence": (mutated(after("resolved", reopen_usdt(2))), "withdrawal_reopened names a live completion from completed, a live resolution or a live failed execution"),
        "a re-resolution after a reopening that reuses the occurrence": (mutated(
            fields("resolved", outcome="not_paid"), drop("resolved balance"),
            after("resolved", reopen_usdt(1), balance(eth_house, "ETH", 0, at(1571)), resolution("resolved again", 1), balance(SEAT_A, "USDT", 35000000, at(1571)), balance(eth_house, "ETH", -fee, at(1571))),
        ), "a resolution's occurrence is one past its attempt's last completion, paid-twice or resolution", ["a attempt_resolved key is once per journal"]),
        "a rail_stopped entry on an open rail": (mutated(after("resume usdt", stopped_on_open, balance(suspense, "USDT", 17000000, at(1581)), mk("deposit_removed", {"identity": stopped_on_open["body"]["identity"], "occurrence": 1}, at(1581), suspense), balance(suspense, "USDT", 16000000, at(1581)))), "a rail_stopped entry is a transfer every other rule would credit"),
        "a rail_stopped entry credited out while its rail is paused": (mutated(before("stopped out", pause("USDT/ethereum", "pause j"))), "a rail_stopped entry is credited out only on a rail neither paused nor closing", ["no credit on a paused rail"]),
        "a rail_stopped entry credited out while its rail is closing": (mutated(before("stopped out", signed("rail_closing", "closing usdt", at(1584), rail="USDT/ethereum")), drop("order", "order balance")), "a rail_stopped entry is credited out only on a rail neither paused nor closing"),
        "a rail_stopped entry credited out past the net cap": (mutated(before("stopped out", lower_net)), "a suspense_credited keeps the asset's net deposits within its net in force"),
        "an enrolment signed before a recovery, submitted after it": (mutated(after("recovery", dict(enrol_c, sign_gen=GEN_1))), "each pilot_account_enrolled signature verifies"),
        "a wallet add signed before a recovery, submitted after it": (mutated(after("recovery", dict(add_w6, sign_gen=GEN_1))), "each owner_wallet_added signature verifies"),
        "a rail_resumed signed before a recovery, submitted after it": (mutated(put("resume btc", sign_gen=GEN_1)), "each rail_resumed signature verifies"),
        "a mainnet limits_changed signed in format 2's test-journal form": (mutated(put("limits", old_form=True)), "each limits_changed signature verifies"),
        "a mainnet house_adjusted signed in format 2's test-journal form": (mutated(put("gain", old_form=True)), "each house_adjusted signature verifies"),
        "a send prepared while the asset is paused by a shortage": (mutated(after("btc authorized", btc_negative("btc authorized")), drop("btc broadcast")), "no attempt on a paused asset's rails", ["while a rail is paused only a cancel is authorized or prepared"]),
        "a house address that is a pending owner wallet": (mutated(after("add W5", house_address("BTC/bitcoin", a["W5"], at(1813)))), "a deposit or house address is no owner wallet on its network"),
        "a deposit address that is an active owner wallet": (mutated(after("address A btc", mk("deposit_address", {"address": a["W1"], "rail": "BTC/bitcoin"}, at(1500), SEAT_B))), "a deposit or house address is no owner wallet on its network"),
        "a deposit address that is a suspended owner wallet": (mutated(drop("confirm W4"), after("resume usdt 2", mk("deposit_address", {"address": a["W4"], "rail": "USDT/ethereum"}, at(1801), SEAT_B))), "a deposit or house address is no owner wallet on its network"),
        "an ETH house address that is a USDT owner wallet": (mutated(after("add W2", house_address("ETH/ethereum", a["W2"], at(2)))), "a deposit or house address is no owner wallet on its network", ["one house address per Ethereum network", jl.ZR["signer"]]),
        "an owner wallet that is already a deposit address": (mutated(after("address A btc", wallet("owner_wallet_added", "BTC/bitcoin", a["deposit A btc"], "add DA1", at(1500), active_at=at(2940)))), "not one of our own addresses"),
        "a Bitcoin preparation with the witness marker and empty witnesses": (mutated(btc_rebuilt([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["btc house"], 8590)], empty_witness=True)), "authorization's terms (spec 1m section 2) (tx is not one whole"),
        "a Bitcoin preparation with an output above 21,000,000 BTC": (mutated(btc_rebuilt([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["btc house"], 21_000_000 * 10**8 + 1)])), "authorization's terms (spec 1m section 2) (tx is not one whole"),
        "a Bitcoin preparation whose outputs sum above 21,000,000 BTC": (mutated(btc_rebuilt([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20000), (a["btc house"], 21_000_000 * 10**8 - 10000)])), "authorization's terms (spec 1m section 2) (tx is not one whole"),
        "an EIP-1559 preparation with an access list": (mutated(usdt_rebuilt(access=[[bytes(20), []]])), "authorization's terms (spec 1m section 2) (tx is not one whole", ["network_fee is gas used times effective price, within the bound"]),
        "an EIP-1559 preparation with y parity 2": (mutated(usdt_rebuilt(parity=2)), "authorization's terms (spec 1m section 2) (tx is not one whole", ["network_fee is gas used times effective price, within the bound"]),
        "an EIP-1559 preparation with r 0": (mutated(usdt_rebuilt(r=0)), "authorization's terms (spec 1m section 2) (tx is not one whole", ["network_fee is gas used times effective price, within the bound"]),
        "an EIP-1559 preparation with s in the upper half": (mutated(usdt_rebuilt(s=jl.SECP256K1_ORDER - 1)), "authorization's terms (spec 1m section 2) (tx is not one whole", ["network_fee is gas used times effective price, within the bound"]),
        "an EIP-1559 preparation with a leading zero byte in its nonce": (mutated(usdt_rebuilt(raw_nonce=b"\x00\x01")), "authorization's terms (spec 1m section 2) (tx is not one whole", ["network_fee is gas used times effective price, within the bound"]),
        "an EIP-1559 preparation with a trailing byte": (mutated(usdt_rebuilt(tail=b"\x00")), "authorization's terms (spec 1m section 2) (tx is not one whole", ["network_fee is gas used times effective price, within the bound"]),
        "a limits_changed whose BTC net is null": (mutated(edit("limits", lambda s: s["body"]["limits"]["BTC"].update(net=None))), jl.ZS["maximum"]),
        "a limits_changed whose USDT exchange_day is 1 above its 1,000 USDT maximum": (mutated(edit("limits", lambda s: s["body"]["limits"]["USDT"].update(exchange_day="1000000001"))), jl.ZS["maximum"]),
        "a limits_changed whose BTC deposit_day is 1 above its 270,000 satoshi maximum": (mutated(edit("limits", lambda s: s["body"]["limits"]["BTC"].update(deposit_day="270001"))), jl.ZS["maximum"]),
        "a mainnet limits_changed with the four keys": (mutated(edit("limits", lambda s: s["body"].update(limits=PILOT_LIMITS))), jl.ZS["five"]),
        "a mainnet USDT credit 1 micro-USDT past the day's deposit_day": (tail_mutated(edit("day credit 2", lambda s: s["body"]["identity"].update(amount="40000001")), fields("day credit 2 balance", available="146000001"), fields("day credit out balance", available="151000001")), jl.ZS["deposit_day"]),
        "a mainnet BTC over_limit entry while the lowered deposit_day has room": (tail_mutated(edit("lower btc deposit_day", lambda s: s["body"]["limits"]["BTC"].update(deposit_day="20000"))), "an over_limit entry's address is bound, its amount at least the minimum"),
        "a launch whose USDT/ethereum token is not Tether's contract": (mutated(edit("launch", lambda s: s["body"]["rails"][2].update(token="0xdac17f958d2ee523a2206206994597c13d831ec8"))), "Tether's pinned contract", ["deposit_credited's token is its rail's token", "deposit_suspense's token is its rail's token", jl.ZR["token"]]),
        "an owner wallet in upper case": (mutated(fields("add W5", address=a["W5"].upper())), "an address on a mainnet rail is canonical"),
        "an owner wallet with the testnet hrp tb": (mutated(fields("add W5", address=w5_testnet)), "an address on a mainnet rail is canonical"),
        "an owner wallet with the regtest part bcrt, named by the check": (mutated(fields("add W5", address=w5_regtest)), "its network's part (bc on bitcoin, tb on bitcoin-testnet4, bcrt on bitcoin-regtest)"),
        "an owner wallet with a bad bech32 checksum": (mutated(fields("add W5", address=w5_bad)), "an address on a mainnet rail is canonical"),
        "an owner wallet that is a P2WSH script address": (mutated(fields("add W5", address=p2wsh)), "an address on a mainnet rail is canonical"),
        "an owner wallet that is the zero address": (mutated(fields("add W6", address="0x" + "0" * 40)), "an address on a mainnet rail is canonical"),
        "an owner wallet that is Tether's contract": (mutated(fields("add W6", address=TETHER)), "an address on a mainnet rail is canonical"),
        "an Ethereum owner wallet in upper-case hex": (mutated(fields("add W6", address="0x" + a["W6"][2:].upper())), "an address on a mainnet rail is canonical"),
        "a mainnet deposit address in upper case": (mutated(after("address A usdt", mk("deposit_address", {"address": a["deposit B btc"].upper(), "rail": "BTC/bitcoin"}, at(1500), SEAT_B))), "an address on a mainnet rail is canonical"),
        "an owner wallet that is the exchange's own house address": (mutated(fields("add W6", address=a["eth house"])), "not one of our own addresses"),
        "an owner wallet on the ETH gas rail": (mutated(fields("add W6", rail="ETH/ethereum")), "an owner wallet is on a user asset's rail"),
        "a Bitcoin owner wallet whose evidence is not base64": (mutated(fields("add W1", evidence="not a signature")), "an owner wallet's evidence is its address's signed message"),
        "a Bitcoin owner wallet whose evidence is an Ethereum signature": (mutated(fields("add W1", evidence=wallet_proof("USDT/ethereum", "add W1"))), "an owner wallet's evidence is its address's signed message"),
        "a Bitcoin owner wallet whose evidence is an empty witness stack": (mutated(fields("add W1", evidence="AA==")), "an owner wallet's evidence is its address's signed message"),
        "a Bitcoin owner wallet whose evidence is a witness stack with a trailing byte": (mutated(fields("add W1", evidence=base64.b64encode(base64.b64decode(wallet_proof("BTC/bitcoin", "add W1")) + b"\x00").decode())), "an owner wallet's evidence is its address's signed message"),
        "an Ethereum owner wallet whose evidence is upper-case hex": (mutated(edit("add W2", lambda s: s["body"].update(evidence=s["body"]["evidence"].upper().replace("0X", "0x")))), "an owner wallet's evidence is its address's signed message"),
        "active_at one microsecond less than 24 hours after the add": (mutated(fields("add W1", active_at=at(1442, -1))), "active_at is at least 24 hours after"),
        "an add while the address is pending": (mutated(after("add W1", wallet("owner_wallet_added", "BTC/bitcoin", a["W1"], "add W1 again", at(2), active_at=at(1442)))), "owner_wallet_added moves an address from none or removed to pending"),
        "an add while the address is active": (mutated(after("address A btc", wallet("owner_wallet_added", "BTC/bitcoin", a["W3"], "add W3 again", at(1500), active_at=at(2940)))), "owner_wallet_added moves an address from none or removed to pending"),
        "an add while the address is suspended": (mutated(after("recovery", wallet("owner_wallet_added", "USDT/ethereum", a["W4"], "add W4 again", at(1741), active_at=at(3181)))), "owner_wallet_added moves an address from none or removed to pending", ["owner_wallet_confirmed names a suspended address"]),
        "a removal of an address never added": (mutated(after("add W1", wallet("owner_wallet_removed", "BTC/bitcoin", a["W5"], "remove W5", at(2)))), "owner_wallet_removed moves a pending, active or suspended address"),
        "a second removal of a removed address": (mutated(after("remove W3", wallet("owner_wallet_removed", "BTC/bitcoin", a["W3"], "remove W3 again", at(1531)))), "owner_wallet_removed moves a pending, active or suspended address"),
        "a confirmation of an active address": (mutated(after("confirm W4", wallet("owner_wallet_confirmed", "BTC/bitcoin", a["W1"], "confirm W1", at(1800), recovery=GEN_2))), "owner_wallet_confirmed names a suspended address and the recovery"),
        "a confirmation of a pending address": (mutated(after("add W5", wallet("owner_wallet_confirmed", "BTC/bitcoin", a["W5"], "confirm W5", at(1813), recovery=GEN_2))), "owner_wallet_confirmed names a suspended address and the recovery"),
        "a confirmation after a removal": (mutated(after("recovery", wallet("owner_wallet_removed", "USDT/ethereum", a["W4"], "remove W4", at(1741)))), "owner_wallet_confirmed names a suspended address and the recovery"),
        "a confirmation for another recovery": (mutated(fields("confirm W4", recovery=GEN_1)), "owner_wallet_confirmed names a suspended address and the recovery"),
        "an owner wallet signed over the removal's tag": (mutated(put("add W1", tag=b"fbx-owner-wallet-removed-v1")), "each owner_wallet_added signature verifies"),
        "an owner wallet signed for another launch hash": (mutated(put("add W1", launch=label_hex("another pilot journal's launch"))), "each owner_wallet_added signature verifies"),
        "an owner wallet signed without the launch hash": (mutated(put("add W1", launch="")), "each owner_wallet_added signature verifies"),
        "an owner wallet signed by one operator": (mutated(put("add W5", signers=[0])), "owner_wallet_added.operators has its type and grammar"),
        "a rail_closing signed over the resume's tag": (mutated(put("closing btc", tag=b"fbx-rail-resumed-v1")), "each rail_closing signature verifies"),
        "an enrolment signed by one operator": (mutated(put("enrol B", signers=[1])), "pilot_account_enrolled.operators has its type and grammar"),
        "a removal reusing an enrolment's nonce": (mutated(fields("remove W3", nonce=label_hex("nonce enrol A", 32))), "new to the journal's one nonce set"),
        "an owner wallet reusing a limits_changed nonce": (mutated(fields("add W4", nonce=label_hex("nonce limits", 32))), "new to the journal's one nonce set"),
        "a service pause reusing a resolution's nonce": (mutated(fields("pause btc", nonce=label_hex("nonce resolved", 32))), "new to the journal's one nonce set"),
        "a service pause carrying a signature": (mutated(put("pause uncertain", signers=[0])), "a rail_paused by an operator carries that operator's one signature"),
        "an operator pause with no signature": (mutated(put("pause btc", signers=[])), "a rail_paused by an operator carries that operator's one signature"),
        "an operator pause signed by both operators": (mutated(put("pause btc", signers=[0, 1])), "rail_paused.operators has its type and grammar", ["rail_resumed names a paused rail"]),
        "a withdrawal to an address never added": (mutated(after("add W6", *usdt_request("to a stranger", a["stranger eth"], at(1813)))), "a mainnet withdrawal goes only to an active owner-inventory address"),
        "a withdrawal to a removed address": (mutated(after("remove W3", mk("withdrawal_requested", {"amount": "10000", "client_id": 3, "fee": "0", "rail": "BTC/bitcoin", "to": a["W3"]}, at(1531), SEAT_A), balance(SEAT_A, "BTC", 0, at(1531), held=10000)), drop("order", "order balance")), "a mainnet withdrawal goes only to an active owner-inventory address"),
        "a withdrawal to a suspended address": (mutated(after("recovery", *usdt_request("to W4", a["W4"], at(1741)))), "a mainnet withdrawal goes only to an active owner-inventory address"),
        "a withdrawal to a pending address": (mutated(after("confirm W4", *usdt_request("to W4", a["W4"], at(1800)))), "a mainnet withdrawal goes only to an active owner-inventory address"),
        "a credit one microsecond before its origin's active_at": (mutated(fields("add W1", active_at=at(1501, 1))), "every origin address is an active owner-inventory address"),
        "an order by an account not enrolled": (mutated(after("order", mk("order_accepted", {"book": "BTC-USDT", "client_id": 1, "lots": 1, "price": 10200000, "reference": 10200000, "side": "sell", "tif": "gtc"}, at(1600), NOT_ENROLLED), balance(NOT_ENROLLED, "BTC", -10000, at(1600), reserved=10000, book="BTC-USDT"))), "order_accepted names an enrolled account", ["a user goes below zero only through"]),
        "a deposit address for an account not enrolled": (mutated(after("address A btc", mk("deposit_address", {"address": btc_address("deposit C btc"), "rail": "BTC/bitcoin"}, at(1500), NOT_ENROLLED))), "deposit_address names an enrolled account"),
        "a credit to an account not enrolled": (mutated(after("address A usdt", mk("deposit_address", {"address": btc_address("deposit C btc"), "rail": "BTC/bitcoin"}, at(1500), NOT_ENROLLED), *credit_and_removal("credit C", NOT_ENROLLED, "BTC/bitcoin", btc_address("deposit C btc"), None, a["W1"], 10000, 0, at(1501), "BTC"))), "deposit_credited names an enrolled account", ["deposit_address names an enrolled account"]),
        "a suspense credit to an account not enrolled": (mutated(put("credit out", account=NOT_ENROLLED), edit("credit out balance", lambda s: s.update(account=NOT_ENROLLED, body=dict(s["body"], available="10000000")))), "suspense_credited names an enrolled account", ["a suspense entry with a bound seat is credited only to that seat"]),
        "a suspense credit of an over_limit entry to another enrolled seat": (mutated(put("credit out", account=SEAT_B), edit("credit out balance", lambda s: s.update(account=SEAT_B, body=dict(s["body"], available="10000000")))), "a suspense entry with a bound seat is credited only to that seat"),
        "a suspense credit of a rail_stopped entry to another enrolled seat": (mutated(put("stopped out", account=SEAT_B), edit("stopped out balance", lambda s: s.update(account=SEAT_B, body=dict(s["body"], available="1000000"))), fields("credit out balance", available="45000000")), "a suspense entry with a bound seat is credited only to that seat"),
        "a withdrawal by an account not enrolled": (mutated(after("add W6", mk("withdrawal_requested", {"amount": "1000000", "client_id": 1, "fee": "0", "rail": "USDT/ethereum", "to": a["W2"]}, at(1813), NOT_ENROLLED), balance(NOT_ENROLLED, "USDT", -1000000, at(1813), held=1000000))), "withdrawal_requested names an enrolled account", ["at most the account's available", "a user goes below zero only through"]),
        "a second account for a seat": (mutated(fields("enrol B", seat="retail-1")), "each seat has at most one account"),
        "one account enrolled for a second seat": (mutated(fields("enrol B", account=SEAT_A)), "an account is enrolled once"),
        "a credit from a stranger's wallet": (mutated(fields("credit btc", origin=[a["stranger btc"]])), "every origin address is an active owner-inventory address"),
        "a BTC credit with one input not from the inventory": (mutated(fields("credit btc", origin=sorted([a["W1"], a["stranger btc"]]))), "every origin address is an active owner-inventory address"),
        "a credit from a wallet removed before it": (mutated(before("credit btc", wallet("owner_wallet_removed", "BTC/bitcoin", a["W1"], "remove W1", at(1500)))), "every origin address is an active owner-inventory address", ["a mainnet withdrawal goes only to an active owner-inventory address", "an authorized send or bump pays the withdrawal's amount to its address", "a mainnet withdrawal_prepared's destination is an active owner wallet at its time"]),
        "an Ethereum credit naming two origins": (mutated(fields("credit usdt", origin=sorted([a["W2"], a["stranger eth"]]))), "an Ethereum deposit's origin is its one Transfer log's from", ["every origin address is an active owner-inventory address"]),
        "an unknown_origin entry whose origin is the inventory": (mutated(fields("unknown", origin=[a["W2"]])), "an unknown_origin entry is a deposit to an account's address"),
        "a suspense credit of an unknown_origin entry": (mutated(after("stopped out", mk("suspense_credited", {"evidence": "a stranger's deposit", "identity": STRANGER_USDT, "occurrence": 1, "operator": operator}, at(1586), SEAT_A), balance(SEAT_A, "USDT", 41000000, at(1586)), balance(suspense, "USDT", 10000000, at(1586))), drop("credit out", "credit out balance", "credit out suspense")), "an unknown_origin entry is never credited", ["only an over_limit or rail_stopped entry"]),
        "a suspense credit of an over_limit entry from a stranger": (mutated(fields("over limit", origin=[a["stranger eth"]])), "only an over_limit or rail_stopped entry whose origin was active owner inventory", ["a mainnet over_limit entry comes from an active owner-inventory origin"]),
        "an authorization to an address removed before it": (mutated(before("btc authorized", wallet("owner_wallet_removed", "BTC/bitcoin", a["W1"], "remove W1", at(1505)))), "an authorized send or bump pays the withdrawal's amount to its address", ["a mainnet withdrawal_prepared's destination is an active owner wallet at its time"]),
        "an authorization for another amount": (mutated(fields("btc authorized", amount="20001"), btc_rebuilt([(DEPOSIT_BTC["txid"], 0)], [(a["W1"], 20001), (a["btc house"], 8589)])), "an authorized send or bump pays the withdrawal's amount to its address"),
        "an authorization that skips an attempt number": (mutated(fields("btc authorized", attempt=2)), "an authorized attempt is one past", ["attempt_authorized follows the withdrawal_prepared state machine", "is its withdrawal's newest authorized attempt", "signed bytes carry exactly its authorization's terms"]),
        "an authorization naming outpoints on an Ethereum rail": (mutated(fields("usdt authorized", inputs_or_nonce=SPENT)), "inputs_or_nonce is the spent outpoints", ["signed bytes carry exactly its authorization's terms"]),
        "an authorization with a stale fence": (mutated(fields("usdt authorized", fence=1)), "a fence token never goes below"),
        "a preparation with a stale fence": (mutated(fields("usdt prepared", fence=1)), "a fence token never goes below"),
        "a preparation with no authorization": (mutated(drop("btc authorized")), "is its withdrawal's newest authorized attempt", ["signed bytes carry exactly its authorization's terms"]),
        "a Bitcoin preparation paying a stranger": (mutated(btc_rebuilt([(DEPOSIT_BTC["txid"], 0)], [(a["stranger btc"], 20000), (a["btc house"], 8590)])), "signed bytes carry exactly its authorization's terms"),
        "a Bitcoin preparation spending another coin": (mutated(btc_rebuilt([(label_hex("another coin"), 1)], [(a["W1"], 20000), (a["btc house"], 8590)])), "signed bytes carry exactly its authorization's terms"),
        "a Bitcoin preparation whose change index is not the change": (mutated(fields("btc prepared", change=0)), "signed bytes carry exactly its authorization's terms"),
        "a Bitcoin preparation in legacy serialization": (shaped(segwit=False), "a Bitcoin preparation is in segwit serialization"),
        "a Bitcoin preparation with a nested-segwit scriptSig": (shaped(script_sig=b"\x16\x00\x14" + bytes([0x5A] * 20)), "every input of a Bitcoin preparation has an empty scriptSig"),
        "a Bitcoin preparation of version 1": (shaped(version=1), "a Bitcoin preparation is version 2"),
        "a Bitcoin preparation with sequence 0xffffffff": (shaped(sequence=0xFFFFFFFF), "every input of a Bitcoin preparation has sequence 0xfffffffd"),
        "a Bitcoin preparation locked at 500,000,000": (shaped(lock=500_000_000), "a Bitcoin preparation's lock time is below 500,000,000"),
        "a Bitcoin preparation whose witness is one item": (shaped(witness=lambda t: [house_signature(t)]), "every input's witness is exactly a signature and a public key"),
        "a Bitcoin preparation whose witness is three items": (shaped(witness=lambda t: [house_signature(t), house_key(t), house_key(t)]), "every input's witness is exactly a signature and a public key"),
        "a Bitcoin preparation whose signature's r has excess zero padding": (shaped(witness=lambda t: [der_padded_r(t), house_key(t)]), "every input's signature is strict DER (BIP 66)"),
        "a Bitcoin preparation with a high-S signature": (shaped(witness=lambda t: [der_signature(house_rs(t)[0], jl.SECP256K1_ORDER - house_rs(t)[1]), house_key(t)]), "every input's signature has r below the curve order and a low s, neither zero"),
        "a Bitcoin preparation with a zero r": (shaped(witness=lambda t: [der_signature(0, house_rs(t)[1]), house_key(t)]), "every input's signature has r below the curve order and a low s, neither zero"),
        "a Bitcoin preparation signed SIGHASH_NONE": (shaped(witness=lambda t: [house_signature(t, 0x02), house_key(t)]), "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)"),
        "a Bitcoin preparation signed SIGHASH_SINGLE": (shaped(witness=lambda t: [house_signature(t, 0x03), house_key(t)]), "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)"),
        "a Bitcoin preparation signed SIGHASH_ALL|ANYONECANPAY": (shaped(witness=lambda t: [house_signature(t, 0x81), house_key(t)]), "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)"),
        "a Bitcoin preparation with a 65-byte key": (shaped(witness=lambda t: [house_signature(t), uncompressed_key(t)]), "every input's public key is a 33-byte compressed point"),
        "a two-input Bitcoin preparation whose second input alone is signed SIGHASH_NONE": (two_shaped(witness=lambda t: [house_signature(t, 0x02 if t == label_hex("a second coin") else 0x01), house_key(t)]), "every input's signature ends in sighash byte 0x01 (SIGHASH_ALL)"),
        "a two-input Bitcoin preparation whose second input alone has sequence 0xfffffffe": (two_shaped(sequence=lambda t: 0xFFFFFFFE if t == label_hex("a second coin") else 0xFFFFFFFD), "every input of a Bitcoin preparation has sequence 0xfffffffd"),
        "a Bitcoin preparation with a 33-byte key on no point": (shaped(witness=lambda t: [house_signature(t), b"\x02" + (5).to_bytes(32, "big")]), "every input's public key is a 33-byte compressed point"),
        "a USDT preparation sending one micro-USDT more": (mutated(rebuilt("usdt prepared", ["usdt sent"], ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000001)))), "an Ethereum withdrawal's transaction is the authorized token transfer"),
        "a USDT preparation at another nonce": (mutated(rebuilt("usdt prepared", ["usdt sent"], ethereum_tx(1, TETHER, usdt_transfer(a["W2"], 10000000)))), "signed bytes carry exactly its authorization's terms"),
        "a USDT preparation for another chain": (mutated(usdt_rebuilt(chain=5)), jl.ZR["chain"]),
        "a resolution of a Bitcoin withdrawal": (mutated(*btc_resolution), "a Bitcoin withdrawal is resolved only while it is ambiguous"),
        "a deposit address on a paused rail": (mutated(after("pause uncertain", address_b_usdt(at(1560)))), "a new deposit address only on an open rail"),
        "a credit on a paused rail": (mutated(before("stopped", *credit_and_removal("credit paused", SEAT_A, "USDT/ethereum", a["deposit A usdt"], TETHER, a["W2"], 1000000, 35000000, at(1574), "USDT"))), "no credit on a paused or closing rail"),
        "a suspense credit on a paused rail": (mutated(before("credit out", pause("USDT/ethereum", "pause c"))), "no credit on a paused rail"),
        "an authorization on a paused rail": (mutated(after("pause uncertain", usdt_auth(2, "bump", 0))), "while a rail is paused only a cancel is authorized or prepared"),
        "a preparation on a paused rail": (mutated(after("usdt sent", usdt_auth(2, "bump", 0)), after("pause uncertain", usdt_prepared(2, "bump", usdt_bump_tx, usdt_bump_txid, 50 * 10**9 * 60000))), "while a rail is paused only a cancel is authorized or prepared"),
        "a bump on a paused rail": (mutated(after("btc sent", pause("BTC/bitcoin", "pause f"), bump)), "while a rail is paused only a cancel is authorized or prepared"),
        "a first broadcast on a paused rail": (mutated(before("btc broadcast", pause("BTC/bitcoin", "pause g"))), "while a rail is paused a broadcast is a cancel's or the rebroadcast"),
        "a deposit address on a closing rail": (mutated(after("closing btc", address_b)), "a new deposit address only on an open rail"),
        "a credit on a closing rail": (mutated(after("closing btc", *credit_and_removal("credit closing", SEAT_A, "BTC/bitcoin", a["deposit A btc"], None, a["W1"], 10000, 0, at(1810), "BTC", reserved=10000))), "no credit on a paused or closing rail"),
        "an order while a rail is closing": (mutated(before("order", signed("rail_closing", "closing usdt", at(1600), rail="USDT/ethereum"))), "no new order while any rail is closing"),
        "a deposit address under a funding stop": (mutated(after("stop on", address_b_usdt(at(1503)))), "a new deposit address only on an open rail"),
        "a deposit address after a resume of a closing rail": (mutated(after("resume closing btc", address_b)), "a new deposit address only on an open rail"),
        "a deposit address after a reconciliation surplus": (mutated(after("btc completed", reconciliation(1), address_b)), "a new deposit address only on an open rail"),
        "a resume signed by one operator": (mutated(put("resume closing btc", signers=[0])), "rail_resumed.operators has its type and grammar"),
        "a resume of a rail that is closing, not paused": (mutated(drop("pause btc")), "rail_resumed names a paused rail"),
        "a funding stop turned off while off": (mutated(drop("stop on")), "funding_stop turns the rail's funding stop on when it is off"),
        "a second rail_closing of one rail": (mutated(after("closing btc", signed("rail_closing", "closing again", at(1810), rail="BTC/bitcoin"))), "a rail_closing key is once per journal"),
        "an enrolment for an unknown seat": (mutated(fields("enrol B", seat="retail-3")), "pilot_account_enrolled.seat has its type and grammar"),
        "a failure naming a stranger's spender that returns the hold": (mutated(btc_without_completion, after("btc sent", btc_fail(1, stranger_spend, 0), tail(balance(SEAT_A, "BTC", 30000, at(1508)))), end_at("tail")), "the balance is the one before plus its cause's move", ["a format-2 balance record is caused by the record before it"]),
        "a failure naming the paid send itself, after its completion was reopened, that returns the hold": (mutated(after("btc completed house", *reopened_paid, dict(btc_fail(1, btc_txid, 1410), time=at(1531)), balance(SEAT_A, "BTC", 30000, at(1531)), tail(balance(btc_house_ledger, "BTC", -1410, at(1531)))), end_at("tail")), "the balance is the one before plus its cause's move", ["a format-2 balance record is caused by the record before it"]),
        "a second unrelated failure of an ambiguous withdrawal": (mutated(*ambiguous, after("ambiguous", tail(btc_fail(2, label_hex("another spend not ours"), 0))), end_at("tail")), ambiguity),
        "a reversal of an ambiguous failure": (mutated(*ambiguous, after("ambiguous", tail(mk("withdrawal_failure_reversed", {"id": Seq("btc request"), "occurrence": 1}, at(1509), SEAT_A))), end_at("tail")), "withdrawal_failure_reversed from failed"),
        "a bump of an ambiguous withdrawal": (mutated(*ambiguous, after("ambiguous", tail(btc_auth(2, "bump", SPENT))), end_at("tail")), "attempt_authorized follows the withdrawal_prepared state machine"),
        "a send of an ambiguous withdrawal": (mutated(*ambiguous, after("ambiguous", tail(btc_auth(2, "send", SPENT))), end_at("tail")), "attempt_authorized follows the withdrawal_prepared state machine"),
        "a recovery preparation from ambiguous without its completion": (mutated(*ambiguous_bump, after("ambiguous", tail(bump_recovered)), end_at("tail")), ZS_NAMES["r1x"]),
        "a resolution of an ambiguous withdrawal signed by one operator": (mutated(*ambiguous, after("ambiguous", tail(btc_resolved("not_paid", [0]))), end_at("tail")), "attempt_resolved.operators has its type and grammar"),
        "a relating failure after an ambiguous one that returns the hold twice": (mutated(btc_without_completion, after("btc sent", *btc_cancel, btc_fail(1, stranger_spend, 0, "ambiguous"), btc_fail(2, cancel_txid, 2000), balance(SEAT_A, "BTC", 50000, at(1508)), tail(balance(btc_house_ledger, "BTC", -2000, at(1508)))), end_at("tail")), "the balance is the one before plus its cause's move"),
        "a reversal of the failure a not_paid resolution made from ambiguous": (mutated(*ambiguous, after("ambiguous", btc_resolved("not_paid"), balance(SEAT_A, "BTC", 30000, at(1509)), mk("withdrawal_failure_reversed", {"id": Seq("btc request"), "occurrence": 1}, at(1510), SEAT_A), tail(balance(SEAT_A, "BTC", 10000, at(1510), held=20000))), end_at("tail")), "a failure both operators made from an ambiguous one is not reversed by a custody report", [not_paid_ambiguous]),
        "a not_paid resolution made from ambiguous, reopened": (mutated(*ambiguous, after("ambiguous", btc_resolved("not_paid"), balance(SEAT_A, "BTC", 30000, at(1509)), tail(mk("withdrawal_reopened", {"attempt": 1, "id": Seq("btc request"), "occurrence": 1}, at(1510), SEAT_A))), end_at("tail")), "a not_paid resolution made from ambiguous is not reopened", [not_paid_ambiguous]),
        "an ambiguous failure resolved not_paid by both operators": (mutated(*ambiguous, after("ambiguous", btc_resolved("not_paid"), *released(0)), end_at("tail")), not_paid_ambiguous),
    }
    taken = {
        "a two-input Bitcoin preparation with the house wallet's shape on both inputs": two_shaped(),
        "an Ethereum authorization after the other rail journals the network house": mutated(drop("house usdt")),
        "two Ethereum authorizations at consecutive nonces after the network house address": mutated(before("usdt authorized", *early_request), end_at("usdt authorized"), after("usdt authorized", early_auth(1))),
        "an unknown_origin entry with an input of no address and one from an active owner wallet": mutated(after("credit btc", *no_address(("deposit_suspense", "unknown", {"asset": "BTC", "reason": "unknown_origin"}), 10000, 0, btc_suspense))),
        "a coin reused after the other withdrawal failed with its proof": mutated(btc_without_completion, after("btc sent", *btc_cancel, *relating(), *btc_request_2(at(1508), 20000, 10000), btc_auth_2(at(1508)))),
        "a withdrawal only authorized, failed from requested with its proof": mutated(*only_authorized, after("btc authorized", *btc_cancel, *relating())),
        "a removal, then a safety cancel authorized and prepared from requested": mutated(*only_authorized, after("btc authorized", removal_w1, mk("attempt_authorized", cancel_terms, at(1507), SEAT_A), mk("withdrawal_prepared", cancel_prepared, at(1507), SEAT_A))),
        "a removal, then a safety cancel authorized and prepared from sending before any result": mutated(after("btc prepared", removal_w1, mk("attempt_authorized", cancel_terms, at(1506), SEAT_A), mk("withdrawal_prepared", cancel_prepared, at(1506), SEAT_A)), drop("btc sent")),
        "the same broadcast result again after a different one": mutated(after("btc broadcast", broadcast_1("unknown"), broadcast_1("broadcast"))),
        "an Ethereum send at a new nonce after a not_paid resolution": mutated(*not_paid, after("stopped out", *send_2)),
        "a Bitcoin second send that shares an outpoint": mutated(after("btc sent", btc_auth(2, "send", SPENT))),
        "a Bitcoin failure proving an authorized attempt never prepared dead too": mutated(btc_without_completion, after("btc sent", btc_auth(2, "bump", SPENT), *cancel_at(3), *relating((1, 2)))),
        "an Ethereum failure after a not_paid resolution, a new send and a cancel at its nonce": mutated(*not_paid, after("stopped out", *send_2[:2], usdt_auth(3, "cancel", 1), usdt_prepared(3, "cancel", cancel_1, cancel_1_id, fee), usdt_failed([resolved_1, eth_proof(2, cancel_1_id)], fee), balance(SEAT_A, "USDT", 46000000, at(1589)), paid_house(-2 * fee))),
        "a revived nonce and a later one, each cancelled, then a failure with both proofs": mutated(*not_paid, after("stopped out", *send_2, *reopened_1, *eth_cancels, usdt_failed([eth_proof(1, cancel_0_id), eth_proof(2, cancel_1_id)], 2 * fee), balance(SEAT_A, "USDT", 46000000, at(1589)), paid_house(-2 * fee))),
        "a revived nonce, the later attempt completed, then the revived one paid twice": mutated(*not_paid, after("stopped out", *send_2, *reopened_1,
            mk("withdrawal_completed", {"attempt": 2, "block": block("eth 11", 26403796), "id": Seq("usdt request"), "network_fee": str(fee), "occurrence": 1, "txid": usdt_send_2_id}, at(1589), SEAT_A),
            balance(SEAT_A, "USDT", 36000000, at(1589)), paid_house(-fee),
            mk("withdrawal_paid_twice", {"amount": "10000000", "attempt": 1, "block": block("eth 12", 26403797), "id": Seq("usdt request"), "network_fee": str(fee), "occurrence": 2, "txid": ethereum_tx(0, TETHER, usdt_transfer(a["W2"], 10000000))[1]}, at(1589), SEAT_A),
            balance(SEAT_A, "USDT", 26000000, at(1589)), paid_house(-2 * fee))),
        "a reconciliation listing an attempt resolved after its cut": mutated(*not_paid, after("resolved house", eth_reconciliation("usdt sent", 0))),
        "a reconciliation listing a reopened resolution's attempt": mutated(*not_paid, after("resolved", reopen_usdt(1), paid_house(0, "reopened house"), eth_reconciliation("reopened house", 0))),
        "a paid resolution reopened": mutated(*paid_reopened),
        "a credit at exactly its origin's active_at": mutated(fields("add W1", active_at=at(1501))),
        "a resolution of attempt 1 while a bump at its nonce is prepared": mutated(before("pause uncertain", usdt_auth(2, "bump", 0), usdt_prepared(2, "bump", usdt_bump_2, usdt_bump_2_id, 50 * 10**9 * 60000))),
        "a not_paid resolution reopened and resolved again paid": mutated(
            fields("resolved", outcome="not_paid"), drop("resolved balance"),
            after("resolved", reopen_usdt(1), balance(eth_house, "ETH", 0, at(1571)), resolution("resolved again", 2), balance(SEAT_A, "USDT", 35000000, at(1571)), balance(eth_house, "ETH", -fee, at(1571))),
        ),
        "a safety cancel under a shortage's asset pause, after a removal": mutated(after("btc sent", btc_negative("btc sent"), wallet("owner_wallet_removed", "BTC/bitcoin", a["W1"], "remove W1", at(1507)), mk("attempt_authorized", cancel_terms, at(1508), SEAT_A), mk("withdrawal_prepared", cancel_prepared, at(1508), SEAT_A))),
        "a withdrawal to a wallet added more than 24 hours before the recovery's cut, after the recovery": mutated(after("recovery", *usdt_request("to W2", a["W2"], at(1741)))),
        "a rebroadcast of an attempt already broadcast while its rail is paused": mutated(after("btc broadcast", pause("BTC/bitcoin", "pause h"), mk("withdrawal_broadcast", {"attempt": 1, "id": Seq("btc request"), "reason": None, "result": "unknown"}, at(1507), SEAT_A))),
        "a safety cancel authorized, prepared and broadcast while its rail is paused": mutated(after("btc sent", pause("BTC/bitcoin", "pause i"), mk("attempt_authorized", cancel_terms, at(1508), SEAT_A), mk("withdrawal_prepared", cancel_prepared, at(1508), SEAT_A), mk("withdrawal_broadcast", {"attempt": 2, "id": Seq("btc request"), "reason": None, "result": "broadcast"}, at(1508), SEAT_A))),
        "a cancel from requested over an authorized attempt never prepared": mutated(
            drop("btc prepared", "btc broadcast", "btc sent", "btc completed"),
            lambda specs: specs.__delitem__(find(specs, "btc completed house") - 1),
            drop("btc completed house", "order", "order balance", "gain", "gain balance"),
            after("btc authorized", mk("attempt_authorized", dict(cancel_terms, fence=2), at(1507), SEAT_A), mk("withdrawal_prepared", cancel_prepared, at(1507), SEAT_A)),
        ),
        "a credit under a funding stop": mutated(before("credit btc", mk("funding_stop", {"on": True, "rail": "BTC/bitcoin"}, at(1500)))),
        "a withdrawal on a closing rail, with no order and no later closing": mutated(drop("order", "order balance", "closing btc", "pause btc", "resume closing btc"), before("btc request", signed("rail_closing", "closing early", at(1504), rail="BTC/bitcoin"))),
        "a deposit address after a reconciliation with no difference": mutated(after("btc completed", reconciliation(0), address_b)),
        "a resolution not_paid, which keeps the hold and books the gas": mutated(drop("resolved balance", "credit out"), lambda specs: specs.__delitem__(find(specs, "credit out suspense") - 1), drop("credit out suspense"), fields("resolved", outcome="not_paid"), fields("stopped out balance", held="10000000")),
    }
    taken.update({
        "a failure naming a stranger's spender leaves the hold ambiguous, with no balance block": mutated(*ambiguous, end_at("ambiguous")),
        "a failure naming the paid send itself, after its completion was reopened, leaves the hold ambiguous": mutated(after("btc completed house", *reopened_paid, tail(dict(btc_fail(1, btc_txid, 1410), time=at(1531)))), end_at("tail")),
        "a failure spent by our own cancel returns the hold": mutated(btc_without_completion, after("btc sent", *btc_cancel, btc_fail(1, cancel_txid, 2000), *released(2000, at(1508))), end_at("tail")),
        "an ambiguous failure, then a failure spent by our own cancel, returns the hold once": mutated(btc_without_completion, after("btc sent", *btc_cancel, btc_fail(1, stranger_spend, 0), btc_fail(2, cancel_txid, 2000), *released(2000, at(1508))), end_at("tail")),
        "an ambiguous failure, then a completion": mutated(*ambiguous, after("ambiguous", mk("withdrawal_completed", {"attempt": 1, "block": block("btc 2", 870007), "id": Seq("btc request"), "network_fee": "1410", "occurrence": 1, "txid": btc_txid}, at(1509), SEAT_A), balance(SEAT_A, "BTC", 10000, at(1509)), tail(balance(btc_house_ledger, "BTC", -1410, at(1509)))), end_at("tail")),
        "an ambiguous failure resolved paid by both operators completes it": mutated(*ambiguous, after("ambiguous", btc_resolved("paid"), balance(SEAT_A, "BTC", 10000, at(1509)), tail(balance(btc_house_ledger, "BTC", -1410, at(1509)))), end_at("tail")),
        "a cancel authorized and prepared from ambiguous, then a failure naming it, returns the hold once": mutated(*ambiguous, after("ambiguous", *cancel_from_ambiguous, btc_fail(2, cancel_txid, 2000), balance(SEAT_A, "BTC", 30000, at(1508)), tail(balance(btc_house_ledger, "BTC", -2000, at(1508)))), end_at("tail")),
        "a recovery preparation from ambiguous of a never-prepared bump, with its completion": mutated(*ambiguous_bump, after("ambiguous", bump_recovered, mk("withdrawal_completed", {"attempt": 2, "block": block("btc 2", 870007), "id": Seq("btc request"), "network_fee": "2000", "occurrence": 1, "txid": btc_bump_txid}, at(1509), SEAT_A), balance(SEAT_A, "BTC", 10000, at(1509)), tail(balance(btc_house_ledger, "BTC", -2000, at(1509)))), end_at("tail")),
    })
    return refused, taken


GENERIC_ALSO = {
    "attempt_authorized": ["is its withdrawal's newest authorized attempt", "signed bytes carry exactly its authorization's terms", "the resolved attempt is live and every other live attempt"],
    "attempt_resolved": ["a format-2 balance record is caused by the record before it", "a suspense_credited keeps the asset's net deposits within its net in force", "the balance is the one before plus its cause's move"],
    "deposit_credited": ["a format-2 balance record is caused by the record before it", "a user goes below zero only through", "a withdrawal request is at most the account's available", "an over_limit entry's address is bound", "the balance is the one before plus its cause's move"],
    "deposit_suspense": ["a format-2 balance record is caused by the record before it", "suspense_credited names a live, uncredited suspense entry", "the balance is the one before plus its cause's move"],
    "rail_paused": ["rail_resumed names a paused rail"],
    "withdrawal_prepared": ["a broadcast follows its attempt's withdrawal_prepared", "a format-2 balance record is caused by the record before it", "a suspense_credited keeps the asset's net deposits within its net in force", "attempt_resolved names a prepared send or bump", "the balance is the one before plus its cause's move", "withdrawal_sent from sending, naming the newest prepared attempt", "withdrawal_sent's txid is its attempt's", "network_fee is gas used times effective price, within the bound"],
}


def mainnet_generic_plants():
    specs = mainnet_specs(tail=False)
    doc = mainnet_doc(specs)
    records = [json.loads(i["line"]) for i in doc["journals"][0]["lines"]]
    kinds = modules()[0].PILOT_KINDS | {"deposit_credited", "deposit_suspense", "withdrawal_prepared", "house_address"}
    plants = {}
    for kind in sorted(kinds):
        index = max(i for i, r in enumerate(records) if r["kind"] == kind)
        names = sorted(records[index]["body"])
        also = GENERIC_ALSO.get(kind, [])
        plants[f"a mainnet {kind} without {names[0]}"] = (mutated(lambda specs, i=index, f=names[0]: specs[i].update(drop_field=f)), f"{kind} has exactly its fields", also)
        plants[f"a mainnet {kind} with an extra field"] = (mutated(lambda specs, i=index: specs[i].update(extra_field=True)), f"{kind} has exactly its fields", also)
        for field in names:
            plants[f"a mainnet {kind} with {field} of the wrong type"] = (mutated(lambda specs, i=index, f=field: specs[i].update(wrong_field=f)), f"{kind}.{field} has its type and grammar", also)
    return plants


PILOT_ETH = TESTS / "record_lines_pilot_eth.json"
ZR_NAMES = {
    "above": "a send's nonce is above the sender's consumed nonces (plan 1zr check 5)",
    "chain": "the chain id is the rail network's (plan 1zr section 3)",
    "deposit_index": "an Ethereum deposit address takes the network's next index from 1 (plan 1zr section 4)",
    "exec": 'a failed execution keeps the hold and kills its nonce (plan 1zr check 7)',
    "gas": 'network_fee is gas used times effective price, within the bound (plan 1zr check 6)',
    "house_index": 'an Ethereum house address has index 0 on both rails (plan 1zr section 4)',
    "killed": 'a failure proof names attempts killed by a failed execution or a not_paid resolution (plan 1zr section 4)',
    "launch": 'pilot_rules launches only the rehearsal rail sets (plan 1zr section 3)',
    "once": "a failure proof counts each spender's gas once (plan 1zr section 4)",
    "pays": "a house operation's transaction pays only our own address (plan 1zr check 4)",
    "per_sender": 'a nonce is reserved per sender (plan 1zr check 5)',
    "principal": 'house operations move no principal (plan 1zr section 4)',
    "recon": "reconciliation lists house operations' gas, never their principal (plan 1zr check 12)",
    "reopen": 'a reopening returns exactly what it booked, once (plan 1zr check 9)',
    "revived": 'a reopened failed execution re-reserves its nonce in every state (plan 1zr check 9)',
    "seat_gate": "a sweep's cancel needs its seat to cover the cancel's own fee (plan 1zr section 4, the sweep-cancel sender gate)",
    "signed": "a pilot-rules deposit address carries both operators' signatures (plan 1zr section 4)",
    "signer": "an Ethereum preparation's signer is the operation's sender (plan 1zr check 5a)",
    "source": "a sweep's source is a bound deposit address on its rail (plan 1zr check 1)",
    "spender_gas": "a failure proof's spenders carry gas on an Ethereum rail and no gas on a Bitcoin rail (plan 1zr section 4)",
    "sweepable": "a sweep is at most its source's sweepable amount (plan 1zr check 1)",
    "test": 'a pilot-rules kind is refused in a test journal (plan 1zr section 2)',
    "token": "the token is the rail's (plan 1zr section 3)",
    "top_up": 'a top-up pays a seat address of its network within the cap (plan 1zr check 2)',
    "waits": "a sweep's send waits for its open top-up (plan 1zr check 3)",
}
ANVIL = [
    "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80",
    "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d",
    "5de4111afa1a4b94908f83103eb1f1706367c2e68ca870fc3fb9a804cdab365a",
    "7c852118294e51e653712a81e05800f419141751be58f605c371e15141b007a6",
]
GWEI = 10**9
FUND = 10**18
SEPOLIA_TOKEN = eth_address("tusdt on sepolia")
PILOT_GEN = {"mainnet_usdt": label_hex("pilot-eth mainnet generation", 32), "rehearsal_sepolia": label_hex("pilot-eth rehearsal generation", 32), "rehearsal_deposit_day": label_hex("pilot-eth deposit_day generation", 32)}


def secp():
    sys.path.insert(0, str(HERE))
    import secp256k1_sec1
    return secp256k1_sec1


def anvil_address(i):
    point = secp().public_key(bytes.fromhex(ANVIL[i]))
    return "0x" + modules()[0].keccak256(point[0].to_bytes(32, "big") + point[1].to_bytes(32, "big"))[12:].hex()


def secp_problems():
    found = [f"anvil account {i} derives {anvil_address(i)}, not {a}" for i, a in enumerate(ANVIL_ADDRESSES) if anvil_address(i) != a]
    digest = hashlib.sha256(b"Satoshi Nakamoto").digest()
    if secp().sign((1).to_bytes(32, "big"), digest)[:2] != (0x934B1EA10A4B3C1757E2B0C017D0B6143CE3C9A7E6A4A49860D7A6AB210EE3D8, 0x2442CE9D2B916064108014783E923EC36B49743E2FFA1C4496F01A512AAFD9E5):
        found.append("RFC 6979's secp256k1 signature of 'Satoshi Nakamoto' under key 1")
    return found


def signed_eth_tx(key, nonce, to, value=0, data=b"", gas=60000, cap=40 * GWEI, chain=1, tip=2 * GWEI):
    jl = modules()[0]
    unsigned = [chain, nonce, tip, cap, gas, bytes.fromhex(to[2:]), value, data, []]
    r, s, parity = secp().sign(bytes.fromhex(ANVIL[key]), jl.keccak256(b"\x02" + rlp(unsigned)))
    raw = b"\x02" + rlp(unsigned + [parity, r, s])
    return raw.hex(), jl.keccak256(raw).hex()


def recipe(name, key, nonce, to, **params):
    return {"__tx__": dict(params, name=name, key=key, nonce=nonce, to=to)}


def txid_of(name):
    return {"__txid__": name}


def fee_of(name):
    return {"__fee__": name}


def gas(used, price):
    return {"effective_price": str(price), "used": str(used)}


def recipes(value, found):
    if isinstance(value, dict):
        if "__tx__" in value:
            found[value["__tx__"]["name"]] = value["__tx__"]
        for v in value.values():
            recipes(v, found)
    elif isinstance(value, list):
        for v in value:
            recipes(v, found)
    return found


def with_txs(value, built):
    if isinstance(value, dict):
        if "__tx__" in value:
            return built[value["__tx__"]["name"]][0]
        if "__txid__" in value:
            return built[value["__txid__"]][1]
        if "__fee__" in value:
            return built[value["__fee__"]][2]
        return {k: with_txs(v, built) for k, v in value.items()}
    if isinstance(value, list):
        return [with_txs(v, built) for v in value]
    return value


def pilot_journal(name, specs):
    jl, _, ed = modules()
    tags = dict(jl.MAINNET_TAGS, deposit_address=b"fbx-deposit-address-v1")
    keys = sorted((ed.secret_to_public(bytes.fromhex(s)).hex(), bytes.fromhex(s)) for s in SECRETS)
    built = {}
    for r in recipes([s["body"] for s in specs], {}).values():
        params = {k: v for k, v in r.items() if k != "name"}
        raw, txid = signed_eth_tx(**params)
        built[r["name"]] = (raw, txid, str(params.get("gas", 60000) * params.get("cap", 40 * GWEI)))
    seqs = {s["name"]: n for n, s in enumerate(specs, 1) if s.get("name")}
    items, gen, launch_hash = [], PILOT_GEN[name], ""
    for n, spec in enumerate(specs, 1):
        kind = spec["kind"]
        body = with_txs(resolve(copy.deepcopy(spec["body"]), seqs), built)
        if kind in tags and "operators" in body:
            unsigned = {k: v for k, v in body.items() if k != "operators"}
            seat = spec.get("signed_for", spec["account"]).encode() if kind == "deposit_address" else b""
            message = tags[kind] + (launch_hash + gen).encode() + seat + canonical(unsigned).encode()
            default = ([0] if body.get("cause") == "operator" else []) if kind == "rail_paused" else [0, 1]
            signers = spec.get("signers", default)
            body["operators"] = [{"operator": keys[i][0], "signature": ed.sign(keys[i][1], message).hex()} if i in (0, 1) else stranger_signature(message) for i in signers]
            body["operators"].sort(key=lambda o: o["operator"])
        record = {"account": spec["account"], "body": body, "fmt": 2, "gen": gen, "kind": kind, "prev": items[-1]["hash"] if items else "0" * 64, "seq": n, "time": spec["time"]}
        line = canonical(record)
        items.append({"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()})
        if kind == "launch":
            launch_hash = items[-1]["hash"]
    return {"name": name, "lines": items}


def stranger_signature(message):
    ed = modules()[2]
    secret = hashlib.sha256(b"a stranger's operator key").digest()
    return {"operator": ed.secret_to_public(secret).hex(), "signature": ed.sign(secret, message).hex()}


def pilot_eth_doc(journals):
    return {"operator_secrets": SECRETS, "journals": [pilot_journal(name, specs) for name, specs in journals]}


def seat_address(rail, account, address, index, label, time, name):
    return mk("deposit_address", {"address": address, "index": index, "nonce": label_hex("nonce " + label, 32), "operators": [], "rail": rail}, time, account, name)


def house_record(rail, address, index, time, name):
    jl = modules()[0]
    asset = rail.split("/")[0]
    return signed("house_address", f"house {rail} {address}", time, name, address=address, asset=asset, index=index, rail=rail) | {"account": jl.ledger_id("01", asset)}


def attempt(kind, op, account, n, destination, amount, nonce, time, name=None):
    return mk("attempt_authorized", {"amount": str(amount), "attempt": n, "destination": destination, "fence": 2, "id": Seq(op), "inputs_or_nonce": nonce, "kind": kind}, time, account, name)


def prepared(kind, op, account, n, tx_name, key, nonce, to, time, name=None, **params):
    return mk("withdrawal_prepared", {"attempt": n, "change": None, "expiry": None, "fence": 2, "id": Seq(op), "kind": kind, "network_fee": fee_of(tx_name), "tx": recipe(tx_name, key, nonce, to, **params), "txid": txid_of(tx_name)}, time, account, name)


def sent(op, account, n, tx_name, time, name=None):
    return [
        mk("withdrawal_broadcast", {"attempt": n, "id": Seq(op), "reason": None, "result": "broadcast"}, time, account),
        mk("withdrawal_sent", {"attempt": n, "id": Seq(op), "txid": txid_of(tx_name)}, time, account, name),
    ]


def completed(op, account, n, tx_name, g, occurrence, time, label, name=None):
    return mk("withdrawal_completed", {"attempt": n, "block": block(label, 26404000 + occurrence), "gas": g, "id": Seq(op), "network_fee": str(gas_total(g)), "occurrence": occurrence, "txid": txid_of(tx_name)}, time, account, name)


def gas_total(g):
    return int(g["used"]) * int(g["effective_price"])


def pilot_specs(name):
    if name == "rehearsal_deposit_day":
        return deposit_day_specs()
    jl, bech, ed = modules()
    operators = sorted(ed.secret_to_public(bytes.fromhex(s)).hex() for s in SECRETS)
    rehearsal = name == "rehearsal_sepolia"
    net = "ethereum-sepolia" if rehearsal else "ethereum"
    btc_rail, eth_rail, usdt_rail = ("BTC/bitcoin-testnet4", "ETH/ethereum-sepolia", "USDT/ethereum-sepolia") if rehearsal else ("BTC/bitcoin", "ETH/ethereum", "USDT/ethereum")
    token = SEPOLIA_TOKEN if rehearsal else TETHER
    chain = 11_155_111 if rehearsal else 1
    hrp = "tb" if rehearsal else "bc"
    btc = lambda label: bech.encode(hrp, 0, label_digest(label)[:20])
    H, SA, SB = ANVIL_ADDRESSES[0], ANVIL_ADDRESSES[1], ANVIL_ADDRESSES[2]
    W1, W2 = btc("owner wallet 1"), eth_address("owner wallet 2")
    E, U = jl.ledger_id("01", "ETH"), jl.ledger_id("01", "USDT")
    rails = [{"minimum": "10000", "rail": btc_rail, "token": None}, {"minimum": "0", "rail": eth_rail, "token": None}, {"minimum": "1000000", "rail": usdt_rail, "token": token}]
    launch = {"assets": jl.ASSETS_2, "limits": copy.deepcopy(PILOT_FIVE_LIMITS), "markets": PILOT_MARKETS, "operators": operators, "rails": rails, "rule_version": 2}
    if rehearsal:
        launch["pilot_rules"] = True
    credit = lambda amount, k, to, label, account, time, name: mk("deposit_credited", {"block": block(label, 26403700 + k), "identity": identity(amount, k, net, to, token, label), "occurrence": 1, "origin": [W2], "rail": usdt_rail}, time, account, name)
    g_t1, g_s1, g_s1b = gas(21000, 30 * GWEI), gas(50000, 30 * GWEI), gas(52000, 30 * GWEI)
    house = FUND - gas_total(g_t1)
    common = [
        mk("launch", launch, at(0), name="launch"),
        mk("book_listed", dict(jl.LISTING, rule_version=2), at(0)),
        mk("account_opened", {}, at(1), SEAT_A),
        signed("pilot_account_enrolled", "enrol A", at(1), "enrol A", account=SEAT_A, seat="retail-1"),
        mk("account_opened", {}, at(1), SEAT_B),
        signed("pilot_account_enrolled", "enrol B", at(1), "enrol B", account=SEAT_B, seat="retail-2"),
        house_record(btc_rail, btc("btc house"), None, at(1), "house btc"),
        house_record(eth_rail, H, 0, at(1), "house eth"),
        house_record(usdt_rail, H, 0, at(1), "house usdt"),
        wallet("owner_wallet_added", btc_rail, W1, "add W1", at(2), "add W1", active_at=at(1442)),
        wallet("owner_wallet_added", usdt_rail, W2, "add W2", at(2), "add W2", active_at=at(1442)),
        seat_address(btc_rail, SEAT_A, btc("deposit A btc"), None, "address A btc", at(1500), "address A btc"),
        seat_address(usdt_rail, SEAT_A, SA, 1, "address A usdt", at(1500), "address A usdt"),
        seat_address(usdt_rail, SEAT_B, SB, 2, "address B usdt", at(1500), "address B usdt"),
        mk("house_funded", {"asset": "ETH", "block": block("fund", 26403690), "identity": identity(FUND, 0, net, H, None, "fund eth house"), "occurrence": 1, "rail": eth_rail}, at(1501), E, "fund"),
        balance(E, "ETH", FUND, at(1501)),
        credit(20000000, 1, SA, "credit A 1", SEAT_A, at(1502), "credit A"),
        balance(SEAT_A, "USDT", 20000000, at(1502)),
        mk("sweep_requested", {"amount": "20000000", "client_id": 1, "rail": usdt_rail, "source": SA}, at(1503), U, "sweep 1"),
        mk("top_up_requested", {"amount": str(5 * 10**15), "client_id": 2, "destination": SA, "rail": eth_rail, "sweep": Seq("sweep 1")}, at(1504), E, "top-up 1"),
        attempt("send", "top-up 1", E, 1, SA, 5 * 10**15, 0, at(1505), "top-up 1 authorized"),
        prepared("send", "top-up 1", E, 1, "top-up 1", 0, 0, SA, at(1505), "top-up 1 prepared", value=5 * 10**15, gas=21000, chain=chain),
        *sent("top-up 1", E, 1, "top-up 1", at(1506), "top-up 1 sent"),
        completed("top-up 1", E, 1, "top-up 1", g_t1, 1, at(1510), "top-up 1 block", "top-up 1 completed"),
        balance(E, "ETH", house, at(1510), name="top-up 1 completed balance"),
        attempt("send", "sweep 1", U, 1, H, 20000000, 0, at(1511), "sweep 1 authorized"),
        prepared("send", "sweep 1", U, 1, "sweep 1", 1, 0, token, at(1511), "sweep 1 prepared", data=usdt_transfer(H, 20000000), chain=chain),
        *sent("sweep 1", U, 1, "sweep 1", at(1512), "sweep 1 sent"),
        completed("sweep 1", U, 1, "sweep 1", g_s1, 1, at(1520), "sweep 1 block", "sweep 1 completed"),
        balance(E, "ETH", house - gas_total(g_s1), at(1520), name="sweep 1 completed balance"),
    ]
    if rehearsal:
        journey = sepolia_journey(token, chain, journey_specs(house - gas_total(g_s1), chain, credit, net, token, eth_rail, usdt_rail, name))
        return copy.deepcopy(common + journey + refund(FUND - gas_total(g_t1) - gas_total(g_s1), journey, net, eth_rail))
    house -= gas_total(g_s1b)
    return copy.deepcopy(common + [
        mk("withdrawal_reopened", {"attempt": 1, "id": Seq("sweep 1"), "occurrence": 1}, at(1521), U, "sweep 1 reopened"),
        balance(E, "ETH", house + gas_total(g_s1b), at(1521), name="sweep 1 reopened balance"),
        completed("sweep 1", U, 1, "sweep 1", g_s1b, 2, at(1522), "sweep 1 block again", "sweep 1 completed again"),
        balance(E, "ETH", house, at(1522), name="sweep 1 completed again balance"),
    ] + journey_specs(house, chain, credit, net, token, eth_rail, usdt_rail, name))


def journey_specs(house, chain, credit, net, token, eth_rail, usdt_rail, name):
    jl = modules()[0]
    H, SA, SB = ANVIL_ADDRESSES[0], ANVIL_ADDRESSES[1], ANVIL_ADDRESSES[2]
    W2 = eth_address("owner wallet 2")
    E, U = jl.ledger_id("01", "ETH"), jl.ledger_id("01", "USDT")
    g_s2f, g_s2, g_w, g_s3, g_c = gas(45000, 30 * GWEI), gas(50000, 30 * GWEI), gas(50000, 30 * GWEI), gas(50000, 25 * GWEI), gas(21000, 55 * GWEI)
    after_w = house - gas_total(g_s2f) - gas_total(g_s2) - gas_total(g_w)
    return [
        credit(3000000, 2, SA, "credit A 2", SEAT_A, at(1530), "credit A 2"),
        balance(SEAT_A, "USDT", 23000000, at(1530)),
        mk("sweep_requested", {"amount": "3000000", "client_id": 3, "rail": usdt_rail, "source": SA}, at(1531), U, "sweep 2"),
        mk("withdrawal_requested", {"amount": "5000000", "client_id": 1, "fee": "0", "rail": usdt_rail, "to": W2}, at(1532), SEAT_A, "withdrawal"),
        balance(SEAT_A, "USDT", 18000000, at(1532), held=5000000),
        attempt("send", "withdrawal", SEAT_A, 1, W2, 5000000, 1, at(1532), "withdrawal authorized"),
        prepared("send", "withdrawal", SEAT_A, 1, "withdrawal", 0, 1, token, at(1532), "withdrawal prepared", data=usdt_transfer(W2, 5000000), chain=chain),
        *sent("withdrawal", SEAT_A, 1, "withdrawal", at(1532), "withdrawal sent"),
        attempt("send", "sweep 2", U, 1, H, 3000000, 1, at(1533), "sweep 2 authorized"),
        prepared("send", "sweep 2", U, 1, "sweep 2 first", 1, 1, token, at(1533), "sweep 2 prepared", data=usdt_transfer(H, 3000000), chain=chain),
        *sent("sweep 2", U, 1, "sweep 2 first", at(1533), "sweep 2 sent"),
        mk("attempt_execution_failed", {"attempt": 1, "block": block("sweep 2 reverted", 26404100), "gas": g_s2f, "id": Seq("sweep 2"), "network_fee": str(gas_total(g_s2f)), "occurrence": 1, "txid": txid_of("sweep 2 first")}, at(1534), U, "sweep 2 execution failed"),
        balance(E, "ETH", house - gas_total(g_s2f), at(1534), name="sweep 2 execution failed balance"),
        attempt("send", "sweep 2", U, 2, H, 3000000, 2, at(1535), "sweep 2 again authorized"),
        prepared("send", "sweep 2", U, 2, "sweep 2 second", 1, 2, token, at(1535), data=usdt_transfer(H, 3000000), chain=chain),
        *sent("sweep 2", U, 2, "sweep 2 second", at(1535)),
        completed("sweep 2", U, 2, "sweep 2 second", g_s2, 1, at(1536), "sweep 2 block", "sweep 2 completed"),
        balance(E, "ETH", house - gas_total(g_s2f) - gas_total(g_s2), at(1536)),
        completed("withdrawal", SEAT_A, 1, "withdrawal", g_w, 1, at(1537), "withdrawal block", "withdrawal completed"),
        balance(SEAT_A, "USDT", 18000000, at(1537)),
        balance(E, "ETH", after_w, at(1537), name="withdrawal completed balance"),
        credit(10000000, 3, SB, "credit B 1", SEAT_B, at(1540), "credit B"),
        balance(SEAT_B, "USDT", 10000000, at(1540)),
        mk("sweep_requested", {"amount": "5000000", "client_id": 4, "rail": usdt_rail, "source": SB}, at(1541), U, "sweep 3"),
        attempt("send", "sweep 3", U, 1, H, 5000000, 0, at(1541), "sweep 3 authorized"),
        prepared("send", "sweep 3", U, 1, "sweep 3", 2, 0, token, at(1541), "sweep 3 prepared", data=usdt_transfer(H, 5000000), chain=chain),
        *sent("sweep 3", U, 1, "sweep 3", at(1541), "sweep 3 sent"),
        mk("rail_paused", {"cause": "uncertain_send", "nonce": label_hex("nonce pause uncertain sweep", 32), "operators": [], "rail": usdt_rail}, at(1545), name="pause uncertain"),
        signed("attempt_resolved", "resolve sweep 3", at(1546), "sweep 3 resolved", attempt=1, block=block("sweep 3 block", 26404200), evidence="receipt status 1 in block 26404200 with odd logs; the house's token balance agrees on both providers", gas=g_s3, id=Seq("sweep 3"), network_fee=str(gas_total(g_s3)), occurrence=1, outcome="paid") | {"account": U},
        balance(E, "ETH", after_w - gas_total(g_s3), at(1546), name="sweep 3 resolved balance"),
        signed("rail_resumed", "resume usdt", at(1547), "resume usdt", rail=usdt_rail),
        mk("sweep_requested", {"amount": "5000000", "client_id": 5, "rail": usdt_rail, "source": SB}, at(1550), U, "sweep 4"),
        mk("top_up_requested", {"amount": str(5 * 10**15), "client_id": 6, "destination": SB, "rail": eth_rail, "sweep": Seq("sweep 4")}, at(1551), E, "top-up 2"),
        attempt("send", "top-up 2", E, 1, SB, 5 * 10**15, 2, at(1551), "top-up 2 authorized"),
        prepared("send", "top-up 2", E, 1, "top-up 2", 0, 2, SB, at(1551), "top-up 2 prepared", value=5 * 10**15, gas=21000, chain=chain),
        *sent("top-up 2", E, 1, "top-up 2", at(1551), "top-up 2 sent"),
        attempt("bump", "top-up 2", E, 2, SB, 5 * 10**15, 2, at(1552), "top-up 2 bump authorized"),
        prepared("bump", "top-up 2", E, 2, "top-up 2 bump", 0, 2, SB, at(1552), value=5 * 10**15, gas=21000, cap=50 * GWEI, chain=chain),
        *sent("top-up 2", E, 2, "top-up 2 bump", at(1552)),
        attempt("cancel", "top-up 2", E, 3, H, 0, 2, at(1553), "top-up 2 cancel authorized"),
        prepared("cancel", "top-up 2", E, 3, "top-up 2 cancel", 0, 2, H, at(1553), gas=21000, cap=60 * GWEI, chain=chain),
        *sent("top-up 2", E, 3, "top-up 2 cancel", at(1553), "top-up 2 cancel sent"),
        mk("withdrawal_failed", {"id": Seq("top-up 2"), "network_fee": str(gas_total(g_c)), "occurrence": 1, "proof": [
            {"attempt": n, "spenders": [{"block": block("cancel block", 26404300), "gas": g_c, "txid": txid_of("top-up 2 cancel")}]} for n in (1, 2)
        ]}, at(1560), E, "top-up 2 failed"),
        balance(E, "ETH", after_w - gas_total(g_s3) - gas_total(g_c), at(1560), name="top-up 2 failed balance"),
        mk("deposit_removed", {"identity": identity(3000000, 2, net, SA, token, "credit A 2"), "occurrence": 1}, at(1570), SEAT_A, "removal"),
        balance(SEAT_A, "USDT", 15000000, at(1570), name="removal balance"),
        mk("reconciliation", {
            "asset": "ETH", "cut": {"gen": PILOT_GEN[name], "seq": Seq("sweep 3 sent")}, "difference": "0", "final_unjournaled_in": [],
            "final_unjournaled_out": [{"amount": str(gas_total(g_s3)), "attempt": 1, "id": Seq("sweep 3")}], "foreign": [],
            "heights": [{"block": block("eth reconciled", 26404400), "rail": eth_rail}], "holdings": str(after_w - gas_total(g_s3)), "owed": str(after_w),
        }, at(1580), name="reconciliation"),
    ]


def eth_house_of(specs):
    e = modules()[0].ledger_id("01", "ETH")
    return int(next(s for s in reversed(specs) if s["kind"] == "balance" and s["account"] == e)["body"]["available"])


def sepolia_journey(token, chain, journey):
    jl = modules()[0]
    H = ANVIL_ADDRESSES[0]
    E, U = jl.ledger_id("01", "ETH"), jl.ledger_id("01", "USDT")
    before, after = journey[:-3], journey[-3:]
    house = eth_house_of(before)
    g_f, g_again = gas(46000, 30 * GWEI), gas(46000, 32 * GWEI)
    failed = lambda occurrence, g, label, time, name: mk("attempt_execution_failed", {"attempt": 1, "block": block(label, 26404310 + occurrence), "gas": g, "id": Seq("sweep 4"), "network_fee": str(gas_total(g)), "occurrence": occurrence, "txid": txid_of("sweep 4 first")}, time, U, name)
    return before + [
        attempt("send", "sweep 4", U, 1, H, 5000000, 1, at(1561), "sweep 4 authorized"),
        prepared("send", "sweep 4", U, 1, "sweep 4 first", 2, 1, token, at(1561), "sweep 4 prepared", data=usdt_transfer(H, 5000000), chain=chain),
        *sent("sweep 4", U, 1, "sweep 4 first", at(1561), "sweep 4 sent"),
        failed(1, g_f, "sweep 4 reverted", at(1562), "sweep 4 execution failed"),
        balance(E, "ETH", house - gas_total(g_f), at(1562), name="sweep 4 execution failed balance"),
        mk("withdrawal_reopened", {"attempt": 1, "id": Seq("sweep 4"), "occurrence": 1}, at(1563), U, "sweep 4 execution reopened"),
        balance(E, "ETH", house, at(1563), name="sweep 4 execution reopened balance"),
        failed(2, g_again, "sweep 4 reverted again", at(1564), "sweep 4 included again"),
        balance(E, "ETH", house - gas_total(g_again), at(1564), name="sweep 4 included again balance"),
    ] + after


def refund(target, specs, net, eth_rail):
    jl = modules()[0]
    E = jl.ledger_id("01", "ETH")
    H = ANVIL_ADDRESSES[0]
    amount = target - eth_house_of(specs)
    return [
        mk("house_funded", {"asset": "ETH", "block": block("refund", 26404500), "identity": identity(amount, 1, net, H, None, "refund eth house"), "occurrence": 1, "rail": eth_rail}, at(1590), E, "refund"),
        balance(E, "ETH", target, at(1590), name="refund balance"),
    ]


DEPOSIT_DAY_NETS = {"BTC": "450000", "USDT": "250000000"}
DD_NET, DD_USDT, DD_BTC, DD_ETH = "ethereum-anvil", "USDT/ethereum-anvil", "BTC/bitcoin-regtest", "ETH/ethereum-anvil"


def five_limits(**changes):
    limits = copy.deepcopy(PILOT_FIVE_LIMITS)
    for asset, values in changes.items():
        limits[asset].update(values)
    return limits


def dd_limits_changed(label, time, limits):
    return signed("limits_changed", label, time, label, limits=limits, markets=PILOT_MARKETS)


def dd_credit(amount, k, to, label, account, time, name, net=DD_NET, rail=DD_USDT, origin=None):
    origin = origin or eth_address("owner wallet 2")
    return mk("deposit_credited", {"block": block(label, 26403700 + k), "identity": identity(amount, k, net, to, SEPOLIA_TOKEN, label), "occurrence": 1, "origin": [origin], "rail": rail}, time, account, name)


def dd_over(amount, k, to, label, time, name, net=DD_NET, rail=DD_USDT, reason="over_limit"):
    suspense = modules()[0].ledger_id("02", "USDT")
    return mk("deposit_suspense", {"asset": "USDT", "block": block(label, 26403700 + k), "identity": identity(amount, k, net, to, SEPOLIA_TOKEN, label), "occurrence": 1, "origin": [eth_address("owner wallet 2")], "rail": rail, "reason": reason}, time, suspense, name)


def deposit_day_specs():
    jl, bech, ed = modules()
    operators = sorted(ed.secret_to_public(bytes.fromhex(s)).hex() for s in SECRETS)
    btc = lambda label: bech.encode("bcrt", 0, label_digest(label)[:20])
    SA, SB = ANVIL_ADDRESSES[1], ANVIL_ADDRESSES[2]
    W1 = btc("owner wallet 1")
    W2 = eth_address("owner wallet 2")
    suspense_btc = jl.ledger_id("02", "BTC")
    suspense_usdt = jl.ledger_id("02", "USDT")
    rails = [{"minimum": "10000", "rail": DD_BTC, "token": None}, {"minimum": "0", "rail": DD_ETH, "token": None}, {"minimum": "1000000", "rail": DD_USDT, "token": SEPOLIA_TOKEN}]
    launch = {"assets": jl.ASSETS_2, "limits": copy.deepcopy(PILOT_FIVE_LIMITS), "markets": PILOT_MARKETS, "operators": operators, "pilot_rules": True, "rails": rails, "rule_version": 2}
    raised = five_limits(BTC={"net": DEPOSIT_DAY_NETS["BTC"]}, USDT={"net": DEPOSIT_DAY_NETS["USDT"]})
    btc_identity = lambda amount, k, label: identity(amount, k, "bitcoin-regtest", btc("deposit A btc"), None, label)
    btc_in = mk("deposit_credited", {"block": block("btc credit", 870001), "identity": btc_identity(100000, 0, "btc credit"), "occurrence": 1, "origin": [W1], "rail": DD_BTC}, at(2890), SEAT_A, "btc credit")
    btc_over = mk("deposit_suspense", {"asset": "BTC", "block": block("btc over", 870002), "identity": btc_identity(10000, 1, "btc over"), "occurrence": 1, "origin": [W1], "rail": DD_BTC, "reason": "over_limit"}, at(2892), suspense_btc, "btc over")
    btc_house = btc("btc house")
    outpoints = [{"txid": btc_identity(100000, 0, "btc credit")["txid"], "vout": 0}]
    send_tx, send_txid = bitcoin_tx([(outpoints[0]["txid"], 0)], [(W1, 20000), (btc_house, 78590)])
    return copy.deepcopy([
        mk("launch", launch, at(0), name="launch"),
        mk("book_listed", dict(jl.LISTING, rule_version=2), at(0)),
        mk("account_opened", {}, at(1), SEAT_A),
        signed("pilot_account_enrolled", "enrol A", at(1), "enrol A", account=SEAT_A, seat="retail-1"),
        mk("account_opened", {}, at(1), SEAT_B),
        signed("pilot_account_enrolled", "enrol B", at(1), "enrol B", account=SEAT_B, seat="retail-2"),
        wallet("owner_wallet_added", DD_BTC, W1, "add W1", at(2), "add W1", active_at=at(1442)),
        wallet("owner_wallet_added", DD_USDT, W2, "add W2", at(2), "add W2", active_at=at(1442)),
        seat_address(DD_BTC, SEAT_A, btc("deposit A btc"), None, "address A btc", at(1500), "address A btc"),
        seat_address(DD_USDT, SEAT_A, SA, 1, "address A usdt", at(1500), "address A usdt"),
        seat_address(DD_USDT, SEAT_B, SB, 2, "address B usdt", at(1500), "address B usdt"),
        dd_limits_changed("raise nets", at(1501), raised),
        dd_credit(60000000, 1, SA, "credit A 1", SEAT_A, at(1502), "credit A 1"),
        balance(SEAT_A, "USDT", 60000000, at(1502)),
        dd_credit(40000000, 2, SA, "credit A 2", SEAT_A, at(1503), "credit A 2"),
        balance(SEAT_A, "USDT", 100000000, at(1503)),
        dd_credit(30000000, 3, SB, "credit B 1", SEAT_B, at(1504), "credit B 1"),
        balance(SEAT_B, "USDT", 30000000, at(1504)),
        dd_over(5000000, 4, SA, "over A 1", at(1505), "over A 1"),
        balance(suspense_usdt, "USDT", 5000000, at(1505)),
        mk("deposit_removed", {"identity": identity(40000000, 2, DD_NET, SA, SEPOLIA_TOKEN, "credit A 2"), "occurrence": 1}, at(1506), SEAT_A, "removal"),
        balance(SEAT_A, "USDT", 60000000, at(1506), name="removal balance"),
        dd_over(10000000, 5, SA, "over A 2", at(1507), "over A 2"),
        balance(suspense_usdt, "USDT", 15000000, at(1507), name="over A 2 balance"),
        mk("suspense_credited", {"evidence": "the owner's own over-limit deposit, credited on the next UTC day", "identity": identity(5000000, 4, DD_NET, SA, SEPOLIA_TOKEN, "over A 1"), "occurrence": 1, "operator": operators[0]}, at(2882), SEAT_A, "credit out"),
        balance(SEAT_A, "USDT", 65000000, at(2882), name="credit out balance"),
        balance(suspense_usdt, "USDT", 10000000, at(2882), name="credit out suspense"),
        btc_in,
        balance(SEAT_A, "BTC", 100000, at(2890), name="btc credit balance"),
        dd_limits_changed("lower btc deposit_day", at(2891), five_limits(BTC={"net": DEPOSIT_DAY_NETS["BTC"], "deposit_day": "90000"}, USDT={"net": DEPOSIT_DAY_NETS["USDT"]})),
        btc_over,
        balance(suspense_btc, "BTC", 10000, at(2892), name="btc over balance"),
        dd_limits_changed("restore btc deposit_day", at(2893), raised),
        house_record(DD_BTC, btc_house, None, at(2894), "house btc"),
        mk("withdrawal_requested", {"amount": "20000", "client_id": 1, "fee": "0", "rail": DD_BTC, "to": W1}, at(2895), SEAT_A, "btc request"),
        balance(SEAT_A, "BTC", 80000, at(2895), held=20000, name="btc request balance"),
        attempt("send", "btc request", SEAT_A, 1, W1, 20000, outpoints, at(2896), "btc authorized"),
        mk("withdrawal_prepared", {"attempt": 1, "change": 1, "expiry": None, "fence": 2, "id": Seq("btc request"), "kind": "send", "network_fee": "1410", "tx": send_tx, "txid": send_txid}, at(2897), SEAT_A, "btc prepared"),
        mk("withdrawal_broadcast", {"attempt": 1, "id": Seq("btc request"), "reason": None, "result": "broadcast"}, at(2898), SEAT_A),
        mk("withdrawal_sent", {"attempt": 1, "id": Seq("btc request"), "txid": send_txid}, at(2898), SEAT_A, "btc sent"),
        mk("withdrawal_completed", {"attempt": 1, "block": block("btc withdrawal", 870010), "gas": None, "id": Seq("btc request"), "network_fee": "1410", "occurrence": 1, "txid": send_txid}, at(2900), SEAT_A, "btc completed"),
        balance(SEAT_A, "BTC", 80000, at(2900), name="btc completed balance"),
        balance(jl.ledger_id("01", "BTC"), "BTC", -1410, at(2900), name="btc completed house"),
    ] + anvil_house_pair())


def anvil_house_pair():
    jl = modules()[0]
    H, SB = ANVIL_ADDRESSES[0], ANVIL_ADDRESSES[2]
    E, U = jl.ledger_id("01", "ETH"), jl.ledger_id("01", "USDT")
    g_t, g_s = gas(21000, 30 * GWEI), gas(50000, 30 * GWEI)
    return [
        house_record(DD_ETH, H, 0, at(2901), "house eth"),
        house_record(DD_USDT, H, 0, at(2901), "house usdt"),
        mk("house_funded", {"asset": "ETH", "block": block("fund", 26403690), "identity": identity(FUND, 0, DD_NET, H, None, "fund eth house"), "occurrence": 1, "rail": DD_ETH}, at(2902), E, "fund"),
        balance(E, "ETH", FUND, at(2902)),
        mk("sweep_requested", {"amount": "10000000", "client_id": 1, "rail": DD_USDT, "source": SB}, at(2903), U, "sweep 1"),
        mk("top_up_requested", {"amount": str(5 * 10**15), "client_id": 2, "destination": SB, "rail": DD_ETH, "sweep": Seq("sweep 1")}, at(2904), E, "top-up 1"),
        attempt("send", "top-up 1", E, 1, SB, 5 * 10**15, 0, at(2905), "top-up 1 authorized"),
        prepared("send", "top-up 1", E, 1, "top-up 1", 0, 0, SB, at(2905), "top-up 1 prepared", value=5 * 10**15, gas=21000, chain=31_337),
        *sent("top-up 1", E, 1, "top-up 1", at(2906), "top-up 1 sent"),
        completed("top-up 1", E, 1, "top-up 1", g_t, 1, at(2910), "top-up 1 block", "top-up 1 completed"),
        balance(E, "ETH", FUND - gas_total(g_t), at(2910), name="top-up 1 completed balance"),
        attempt("send", "sweep 1", U, 1, H, 10000000, 0, at(2911), "sweep 1 authorized"),
        prepared("send", "sweep 1", U, 1, "sweep 1", 2, 0, SEPOLIA_TOKEN, at(2911), "sweep 1 prepared", data=usdt_transfer(H, 10000000), chain=31_337),
        *sent("sweep 1", U, 1, "sweep 1", at(2912), "sweep 1 sent"),
        completed("sweep 1", U, 1, "sweep 1", g_s, 1, at(2920), "sweep 1 block", "sweep 1 completed"),
        balance(E, "ETH", FUND - gas_total(g_t) - gas_total(g_s), at(2920), name="sweep 1 completed balance"),
    ]


PILOT_JOURNALS = ("mainnet_usdt", "rehearsal_sepolia", "rehearsal_deposit_day")


def pilot_mutated(journal, *steps):
    def build():
        journals = []
        for name in PILOT_JOURNALS:
            specs = pilot_specs(name)
            if name == journal:
                for step in steps:
                    step(specs)
            journals.append((name, specs))
        return pilot_eth_doc(journals)
    return build


def pilot_eth_rendered():
    return render(pilot_mutated(None)())


def recipe_of(name, **changes):
    return edit(name, lambda s: s["body"]["tx"]["__tx__"].update(changes))


def end_with(name):
    def step(specs):
        i = find(specs, name) + 1
        while i < len(specs) and specs[i]["kind"] == "balance":
            i += 1
        del specs[i:]
    return step


def drop_block(name):
    def step(specs):
        i = find(specs, name)
        j = i + 1
        while j < len(specs) and specs[j]["kind"] == "balance":
            j += 1
        del specs[i:j]
    return step


def append(*made):
    def step(specs):
        specs.extend(copy.deepcopy(m) for m in made)
    return step


def appended_with_house(build):
    def step(specs):
        jl = modules()[0]
        e = jl.ledger_id("01", "ETH")
        house = int(next(s for s in reversed(specs) if s["kind"] == "balance" and s["account"] == e)["body"]["available"])
        specs.extend(copy.deepcopy(m) for m in build(house))
    return step


def shifted(name, by):
    return edit(name, lambda s: s["body"].update(available=str(int(s["body"]["available"]) + by)))


def pilot_eth_plants():
    jl = modules()[0]
    E, U = jl.ledger_id("01", "ETH"), jl.ledger_id("01", "USDT")
    H, SA, SB = ANVIL_ADDRESSES[:3]
    W2 = eth_address("owner wallet 2")
    ZR = ZR_NAMES
    g = gas(45000, 30 * GWEI)
    gc = gas(21000, 55 * GWEI)
    t1 = 21000 * 30 * GWEI
    s1 = 50000 * 30 * GWEI
    g_used = gas(21001, 30 * GWEI)
    main, rehearsal = "mainnet_usdt", "rehearsal_sepolia"
    w_failed = lambda house: [
        mk("attempt_execution_failed", {"attempt": 1, "block": block("withdrawal reverted", 26404150), "gas": g, "id": Seq("withdrawal"), "network_fee": str(gas_total(g)), "occurrence": 1, "txid": txid_of("withdrawal")}, at(1533), SEAT_A, "withdrawal execution failed"),
        balance(E, "ETH", house - gas_total(g), at(1533), name="withdrawal execution failed balance"),
    ]
    w_failed_hold = lambda house: [w_failed(house)[0], balance(SEAT_A, "USDT", 23000000, at(1533)), w_failed(house)[1]]
    w_failed_bump = lambda house: w_failed(house) + [attempt("bump", "withdrawal", SEAT_A, 2, W2, 5000000, 1, at(1534))]
    top_up_3 = lambda nonce: [
        mk("top_up_requested", {"amount": str(10**15), "client_id": 7, "destination": SA, "rail": "ETH/ethereum", "sweep": Seq("sweep 2")}, at(1532), E, "top-up 3"),
        attempt("send", "top-up 3", E, 1, SA, 10**15, nonce, at(1532)),
    ]
    seat_cancel = [
        attempt("cancel", "sweep 2", U, 2, SA, 0, 1, at(1534)),
        prepared("cancel", "sweep 2", U, 2, "sweep 2 seat cancel", 1, 1, SA, at(1534), "sweep 2 seat cancel prepared", gas=21000, cap=40 * GWEI),
    ]
    killed = lambda first: lambda house: [
        attempt("send", "sweep 2", U, 2, H, 3000000, 2, at(1535)),
        prepared("send", "sweep 2", U, 2, "sweep 2 second", 1, 2, TETHER, at(1535), data=usdt_transfer(H, 3000000)),
        *sent("sweep 2", U, 2, "sweep 2 second", at(1535)),
        attempt("cancel", "sweep 2", U, 3, SA, 0, 2, at(1536)),
        prepared("cancel", "sweep 2", U, 3, "sweep 2 cancel", 1, 2, SA, at(1536), gas=21000, cap=60 * GWEI),
        *sent("sweep 2", U, 3, "sweep 2 cancel", at(1536)),
        mk("withdrawal_failed", {"id": Seq("sweep 2"), "network_fee": str(gas_total(gc)), "occurrence": 1, "proof": ([
            {"attempt": 1, "spenders": [{"block": block("sweep 2 reverted", 26404100), "gas": None, "txid": txid_of("sweep 2 first")}]}] if first else []) + [
            {"attempt": 2, "spenders": [{"block": block("sweep 2 cancel block", 26404110), "gas": gc, "txid": txid_of("sweep 2 cancel")}]}]}, at(1537), U),
        balance(E, "ETH", house - gas_total(gc), at(1537)),
    ]
    revived = lambda nonce: lambda house: [
        mk("withdrawal_reopened", {"attempt": 1, "id": Seq("sweep 2"), "occurrence": 1}, at(1535), U),
        balance(E, "ETH", house + gas_total(g), at(1535)),
        mk("deposit_credited", {"block": block("credit A 4", 26403704), "identity": identity(2000000, 4, "ethereum", SA, TETHER, "credit A 4"), "occurrence": 1, "origin": [W2], "rail": "USDT/ethereum"}, at(1536), SEAT_A),
        balance(SEAT_A, "USDT", 20000000, at(1536), held=5000000),
        mk("sweep_requested", {"amount": "2000000", "client_id": 7, "rail": "USDT/ethereum", "source": SA}, at(1537), U, "sweep 5"),
        attempt("send", "sweep 5", U, 1, H, 2000000, nonce, at(1537)),
    ]
    usdt_recon = lambda: append(mk("reconciliation", {
        "asset": "USDT", "cut": {"gen": PILOT_GEN[main], "seq": Seq("removal balance")}, "difference": "0", "final_unjournaled_in": [], "final_unjournaled_out": [], "foreign": [],
        "heights": [{"block": block("usdt reconciled", 26404410), "rail": "USDT/ethereum"}], "holdings": "25000000", "owed": "25000000",
    }, at(1590)))
    btc_identity_a = identity(30000, 0, "bitcoin", btc_address("deposit A btc"), None, "deposit A btc 1")
    btc_tx_a, btc_txid_a = bitcoin_tx([(btc_identity_a["txid"], 0)], [(btc_address("owner wallet 1"), 20000), (btc_address("btc house"), 8590)])
    btc_failure = lambda with_gas: [
        mk("deposit_credited", {"block": block("btc credit", 870001), "identity": btc_identity_a, "occurrence": 1, "origin": [btc_address("owner wallet 1")], "rail": "BTC/bitcoin"}, at(1590), SEAT_A),
        balance(SEAT_A, "BTC", 30000, at(1590)),
        mk("withdrawal_requested", {"amount": "20000", "client_id": 2, "fee": "0", "rail": "BTC/bitcoin", "to": btc_address("owner wallet 1")}, at(1591), SEAT_A, "btc request"),
        balance(SEAT_A, "BTC", 10000, at(1591), held=20000),
        attempt("send", "btc request", SEAT_A, 1, btc_address("owner wallet 1"), 20000, [{"txid": btc_identity_a["txid"], "vout": 0}], at(1592)),
        mk("withdrawal_prepared", {"attempt": 1, "change": 1, "expiry": None, "fence": 2, "id": Seq("btc request"), "kind": "send", "network_fee": "1410", "tx": btc_tx_a, "txid": btc_txid_a}, at(1592), SEAT_A),
        mk("withdrawal_broadcast", {"attempt": 1, "id": Seq("btc request"), "reason": None, "result": "broadcast"}, at(1592), SEAT_A),
        mk("withdrawal_sent", {"attempt": 1, "id": Seq("btc request"), "txid": btc_txid_a}, at(1592), SEAT_A),
        mk("withdrawal_failed", {"id": Seq("btc request"), "network_fee": "0", "occurrence": 1, "proof": [{"attempt": 1, "spenders": [dict({"block": block("btc spend", 870008), "txid": label_hex("a spend not ours")}, **({"gas": None} if with_gas else {}))]}]}, at(1593), SEAT_A),
    ]
    eth_recon = lambda entry: appended_with_house(lambda house: [mk("reconciliation", {
        "asset": "ETH", "cut": {"gen": PILOT_GEN[main], "seq": Seq("reconciliation")}, "difference": "0", "final_unjournaled_in": [],
        "final_unjournaled_out": [{"amount": str(gas_total(gc)), "attempt": 3, "id": Seq("top-up 2")}] if entry else [], "foreign": [],
        "heights": [{"block": block("eth reconciled again", 26404500), "rail": "ETH/ethereum"}], "holdings": str(house - (gas_total(gc) if entry else 0)), "owed": str(house),
    }, at(1595))])
    sweep_after_removal = mk("sweep_requested", {"amount": "1000000", "client_id": 7, "rail": "USDT/ethereum", "source": SA}, at(1590), U, "sweep 5")
    balance_check = ["a format-2 balance record is caused by the record before it", "the balance is the one before plus its cause's move"]
    refused = {
        "pilot_rules on the mainnet rails": (main, [], [edit("launch", lambda s: s["body"].update(pilot_rules=True))], ZR["launch"]),
        "chain id 1 in the rehearsal": (rehearsal, [], [recipe_of("sweep 1 prepared", chain=1)], ZR["chain"]),
        "chain id 11,155,111 in mainnet": (main, [], [recipe_of("top-up 1 prepared", chain=11_155_111)], ZR["chain"]),
        "a rehearsal sweep to Tether": (rehearsal, [], [recipe_of("sweep 1 prepared", to=TETHER)], ZR["token"]),
        "a seat address at index 0": (main, [end_with("address A usdt")], [fields("address A usdt", index=0)], ZR["deposit_index"]),
        "a seat address at index 3 after 1": (main, [end_with("address B usdt")], [fields("address B usdt", index=3)], ZR["deposit_index"]),
        "an Ethereum house address at index 1": (main, [end_with("house usdt")], [fields("house usdt", index=1)], ZR["house_index"]),
        "a sweep while the ETH house record is missing": (main, [end_with("sweep 1"), drop_block("fund")], [drop("house eth")], ZR["house_index"]),
        "a sweep from an address no account holds": (main, [end_with("sweep 1")], [fields("sweep 1", source=eth_address("nobody's address"))], ZR["source"], [ZR["sweepable"]]),
        "a sweep above its source's credits": (main, [end_with("sweep 1")], [fields("sweep 1", amount="20000001")], ZR["sweepable"]),
        "a sweep after its source's credit was removed": (main, [], [append(sweep_after_removal)], ZR["sweepable"]),
        "a top-up to an outside address": (main, [end_with("top-up 1")], [fields("top-up 1", destination=eth_address("outside"))], ZR["top_up"]),
        "a top-up of 10^16 + 1 wei": (main, [end_with("top-up 1")], [fields("top-up 1", amount=str(10**16 + 1))], ZR["top_up"]),
        "a sweep's send authorized while its top-up is sending": (main, [end_with("top-up 1 prepared")], [append(attempt("send", "sweep 1", U, 1, H, 20000000, 0, at(1505)))], ZR["waits"]),
        "a sweep transfer to the owner's wallet": (main, [end_with("sweep 1 prepared")], [recipe_of("sweep 1 prepared", data=usdt_transfer(W2, 20000000))], ZR["pays"]),
        "a top-up at a nonce a live withdrawal holds": (main, [end_with("withdrawal sent"), append(*top_up_3(2))], [lambda specs: specs[-1]["body"].update(inputs_or_nonce=1)], ZR["per_sender"]),
        "a send at a nonce the sender's completion consumed": (main, [end_with("sweep 2 again authorized")], [fields("sweep 2 again authorized", inputs_or_nonce=0)], ZR["above"]),
        "a completion's network_fee off its gas by 1 wei": (main, [end_with("top-up 1 completed")], [fields("top-up 1 completed", network_fee=str(t1 + 1)), shifted("top-up 1 completed balance", -1)], ZR["gas"]),
        "a completion using more gas than its limit": (main, [end_with("top-up 1 completed")], [fields("top-up 1 completed", gas=g_used, network_fee=str(gas_total(g_used))), shifted("top-up 1 completed balance", t1 - gas_total(g_used))], ZR["gas"]),
        "a failed execution whose block returns the hold": (main, [end_with("withdrawal sent")], [appended_with_house(w_failed_hold)], ZR["exec"], balance_check),
        "a bump at the nonce a failed execution killed": (main, [end_with("withdrawal sent"), appended_with_house(w_failed)], [appended_with_house(lambda h: w_failed_bump(h)[2:])], ZR["exec"], ["an authorized attempt conflicts with every live earlier attempt"]),
        "a reopened sweep completion returning 2 x gas": (main, [end_with("sweep 1 reopened")], [shifted("sweep 1 reopened balance", s1)], ZR["reopen"], ["the balance is the one before plus its cause's move"]),
        "a sweep completion debiting the USDT house": (main, [end_with("sweep 1 completed")], [after("sweep 1 completed", balance(U, "USDT", -20000000, at(1520)))], ZR["principal"], balance_check),
        "a sweep's amount in the USDT reconciliation": (main, [usdt_recon()], [lambda specs: specs[-1]["body"].update(final_unjournaled_out=[{"amount": "5000000", "attempt": 1, "id": Seq("sweep 3")}], holdings="20000000")], ZR["recon"], ["no out entry names an attempt a live resolution names"]),
        "a pilot-rules deposit address signed by one operator and a stranger": (main, [end_with("address B usdt")], [put("address B usdt", signers=[0, 9])], ZR["signed"], ["both of the generation's operator keys sign"]),
        "a pilot-rules deposit address reusing a nonce": (main, [end_with("address B usdt")], [edit("address B usdt", lambda s: s["body"].update(nonce=label_hex("nonce address A usdt", 32)))], ZR["signed"]),
        "a pilot-rules deposit address signed for another seat": (main, [end_with("address B usdt")], [put("address B usdt", signed_for=SEAT_A)], ZR["signed"], ["each deposit_address signature verifies against its operator key"]),
        "a sweep signed by the house key": (main, [end_with("sweep 1 prepared")], [recipe_of("sweep 1 prepared", key=0)], ZR["signer"]),
        "a top-up signed by a seat key": (main, [end_with("top-up 1 prepared")], [recipe_of("top-up 1 prepared", key=1)], ZR["signer"]),
        "one cancel under a send and a bump with its gas summed twice": (main, [end_with("top-up 2 failed")], [fields("top-up 2 failed", network_fee=str(2 * gas_total(gc))), shifted("top-up 2 failed balance", -gas_total(gc))], ZR["once"]),
        "a failure whose proof omits an attempt a failed execution killed": (main, [end_with("sweep 2 execution failed"), appended_with_house(killed(True))], [end_with("sweep 2 execution failed"), appended_with_house(killed(False))], ZR["killed"]),
        "a Bitcoin failure proof whose spender carries gas": (main, [append(*btc_failure(False))], [lambda specs: specs.__delitem__(slice(len(specs) - len(btc_failure(False)), None)), append(*btc_failure(True))], ZR["spender_gas"]),
        "an Ethereum failure proof whose spender has no gas": (main, [end_with("top-up 2 failed")], [edit("top-up 2 failed", lambda s: [sp.pop("gas") for e in s["body"]["proof"] for sp in e["spenders"]])], ZR["spender_gas"]),
        "a reconciliation listing gas a live failure booked at its cut": (main, [eth_recon(False)], [lambda specs: specs.pop(), eth_recon(True)], "no out entry names an attempt whose gas a record live at the cut had booked"),
        "a sweep's cancel whose seat cannot pay its fee": (main, [end_with("sweep 2 sent"), append(*seat_cancel)], [recipe_of("sweep 2 seat cancel prepared", cap=164 * GWEI)], ZR["seat_gate"]),
        "a later operation's send at a reopened failed execution's nonce": (main, [end_with("sweep 2 execution failed"), appended_with_house(revived(2))], [end_with("sweep 2 execution failed"), appended_with_house(revived(1))], ZR["revived"]),
    }
    refused = {what: (spec[0], spec[1], spec[2], spec[3], spec[4] if len(spec) > 4 else []) for what, spec in refused.items()}
    w_ambiguous = mk("withdrawal_failed", {"id": Seq("withdrawal"), "network_fee": "0", "occurrence": 1, "proof": [{"attempt": 1, "spenders": [{"block": block("withdrawal stranger", 26404140), "gas": None, "txid": label_hex("a spend not ours")}]}]}, at(1533), SEAT_A)
    w_reopened = lambda house: [
        mk("withdrawal_reopened", {"attempt": 1, "id": Seq("withdrawal"), "occurrence": 1}, at(1534), SEAT_A),
        balance(E, "ETH", house + gas_total(g), at(1534)),
    ]
    taken = {
        "a failed execution of an ambiguous withdrawal, and its reopening": (main, [end_with("withdrawal sent"), append(w_ambiguous), appended_with_house(w_failed), appended_with_house(w_reopened)]),
        "a seat sweep at nonce 1 while the house's withdrawal holds nonce 1": (main, [end_with("sweep 2 sent")]),
        "a top-up at the house's next nonce while its withdrawal holds the nonce before": (main, [end_with("withdrawal sent"), append(*top_up_3(2))]),
    }
    zs_refused, zs_taken = deposit_day_plants()
    refused.update(zs_refused)
    taken.update(zs_taken)
    return refused, taken


ZS_NAMES = {
    "five": "a pilot-rules journal's limits map has the five keys, deposit_day between day and exchange_day (plan 1zs section 3.2)",
    "four": "only a pilot-rules journal carries deposit_day: any other journal's limits keeps its four keys (plan 1zs section 3.2)",
    "launch": "a pilot-rules launch's BTC and USDT deposit_day, day, exchange_day and net are exactly the 2026-12-04 values (plan 1zs section 3.3)",
    "maximum": "in a pilot-rules journal BTC's and USDT's deposit_day, day, exchange_day and net are never null and at most the 2026-12-04 maxima (plan 1zs section 3.3)",
    "deposit_day": "a credit keeps its account's credits of the asset on the record's UTC day within the deposit_day in force (plan 1zs section 3.2)",
    "credit_out": "a suspense_credited keeps the account's credits of the asset on its UTC day within the deposit_day in force (plan 1zs section 3.2)",
    "age": "a send or bump is prepared at most 60 minutes after its authorization's time (plan 1zs R1)",
    "r1x": "an expired send or bump is prepared only while its rail is paused, or any live unprepared one while its withdrawal is ambiguous, without a live completion, at one live nonce, and followed in its transaction by its final completion or, on Ethereum, its final failed execution (plan 1zs R1x; plan 1zzc)",
    "r1x_sent": "a recovery preparation is never sent (plan 1zs R1x)",
    "r1x_broadcast": "a recovery preparation is never broadcast (plan 1zs R1x)",
    "r2": "while a withdrawal has an expired attempt only a cancel is authorized (plan 1zs R2)",
    "r3": "a withdrawal_requested on a rail with an expired attempt is refused with reason limit (plan 1zs R3)",
}
LIMITS_GRAMMAR = "a limits map follows section 2"
OVER_LIMIT = "an over_limit entry's address is bound, its amount at least the minimum"


def deposit_day_plants():
    jl = modules()[0]
    Z = ZS_NAMES
    dd, main, rehearsal = "rehearsal_deposit_day", "mainnet_usdt", "rehearsal_sepolia"
    SA, SB = ANVIL_ADDRESSES[1], ANVIL_ADDRESSES[2]
    suspense = jl.ledger_id("02", "USDT")
    four = lambda limits: {a: {k: v for k, v in e.items() if k != "deposit_day"} for a, e in limits.items()}
    raised = {"BTC": {"net": DEPOSIT_DAY_NETS["BTC"]}, "USDT": {"net": DEPOSIT_DAY_NETS["USDT"]}}
    launch_with = lambda **changes: fields("launch", limits=five_limits(**changes))
    raise_with = lambda **plants: fields("raise nets", limits=five_limits(**{a: dict(raised[a], **plants.get(a, {})) for a in raised}))
    credit = lambda amount, k, label, time, name, account=SEAT_A, to=SA: dd_credit(amount, k, to, label, account, time, name)
    stepped = lambda amount: [credit(amount, 6, "credit A 3", at(1510), "credit A 3"), balance(SEAT_A, "USDT", 65000000 + amount, at(1510), name="credit A 3 balance")]
    resize = lambda amount: [fields("credit A 3", identity=identity(amount, 6, DD_NET, SA, SEPOLIA_TOKEN, "credit A 3")), fields("credit A 3 balance", available=str(65000000 + amount))]
    btc_house = btc_address("btc house")
    w1 = btc_address("owner wallet 1")
    btc_identity = identity(30000, 0, "bitcoin", btc_address("deposit A btc"), None, "deposit A btc 1")
    outpoints = [{"txid": btc_identity["txid"], "vout": 0}]
    send_tx, send_txid = bitcoin_tx([(btc_identity["txid"], 0)], [(w1, 20000), (btc_house, 8590)])
    cancel_tx, cancel_txid = bitcoin_tx([(btc_identity["txid"], 0)], [(btc_house, 28590)])
    sent_at = 1592
    bitcoin_at = lambda base: [
        mk("deposit_credited", {"block": block("btc credit", 870001), "identity": btc_identity, "occurrence": 1, "origin": [w1], "rail": "BTC/bitcoin"}, at(base), SEAT_A),
        balance(SEAT_A, "BTC", 30000, at(base)),
        mk("withdrawal_requested", {"amount": "20000", "client_id": 2, "fee": "0", "rail": "BTC/bitcoin", "to": w1}, at(base + 1), SEAT_A, "btc request"),
        balance(SEAT_A, "BTC", 10000, at(base + 1), held=20000),
        attempt("send", "btc request", SEAT_A, 1, w1, 20000, outpoints, at(base + 2), "btc authorized"),
    ]
    bitcoin_withdrawal = bitcoin_at(sent_at - 2)
    prepared_at = lambda time: mk("withdrawal_prepared", {"attempt": 1, "change": 1, "expiry": None, "fence": 2, "id": Seq("btc request"), "kind": "send", "network_fee": "1410", "tx": send_tx, "txid": send_txid}, at(time), SEAT_A, "btc prepared")
    send_prepared = lambda minutes: prepared_at(sent_at + minutes)
    cancel_authorized = lambda minutes: attempt("cancel", "btc request", SEAT_A, 2, btc_house, 0, outpoints, at(sent_at + minutes), "btc cancel authorized")
    cancel_prepared = lambda minutes: mk("withdrawal_prepared", {"attempt": 2, "change": None, "expiry": None, "fence": 2, "id": Seq("btc request"), "kind": "cancel", "network_fee": "1410", "tx": cancel_tx, "txid": cancel_txid}, at(sent_at + minutes), SEAT_A, "btc cancel prepared")
    recovery_pause = pause("BTC/bitcoin", "btc recovery pause")
    recovery_completed = lambda minutes: [
        mk("withdrawal_completed", {"attempt": 1, "block": block("btc recovery", 870007), "gas": None, "id": Seq("btc request"), "network_fee": "1410", "occurrence": 1, "txid": send_txid}, at(sent_at + minutes), SEAT_A, "btc recovery completed"),
        balance(SEAT_A, "BTC", 10000, at(sent_at + minutes), name="btc recovery balance"),
        balance(jl.ledger_id("01", "BTC"), "BTC", -1410, at(sent_at + minutes), name="btc recovery house"),
    ]
    recovery_resumed = mk("rail_resumed", {"nonce": label_hex("nonce btc recovery resume", 32), "operators": [], "rail": "BTC/bitcoin"}, at(sent_at + 62))
    recovery_broadcast = mk("withdrawal_broadcast", {"attempt": 1, "id": Seq("btc request"), "reason": None, "result": "broadcast"}, at(sent_at + 63), SEAT_A)
    second_request_at = lambda time: [
        mk("withdrawal_requested", {"amount": "10000", "client_id": 3, "fee": "0", "rail": "BTC/bitcoin", "to": w1}, at(time), SEAT_A, "btc second request"),
        balance(SEAT_A, "BTC", 0, at(time), held=30000),
    ]
    second_request = lambda minutes: second_request_at(sent_at + minutes)
    late_credit = lambda minutes: [
        mk("deposit_credited", {"block": block("credit B 2", 26403710), "identity": identity(3000000, 5, "ethereum", SB, TETHER, "credit B 2"), "occurrence": 1, "origin": [eth_address("owner wallet 2")], "rail": "USDT/ethereum"}, at(sent_at + minutes), SEAT_B, "late credit"),
        balance(SEAT_B, "USDT", 13000000, at(sent_at + minutes), name="late credit balance"),
    ]
    late = lambda minutes: [put("late credit", time=at(sent_at + minutes)), put("late credit balance", time=at(sent_at + minutes))]
    w2 = eth_address("owner wallet 2")
    usdt_in_flight = [
        mk("withdrawal_requested", {"amount": "5000000", "client_id": 9, "fee": "0", "rail": "USDT/ethereum", "to": w2}, at(1600), SEAT_A, "usdt request"),
        balance(SEAT_A, "USDT", 10000000, at(1600), held=5000000),
        attempt("send", "usdt request", SEAT_A, 1, w2, 5000000, 3, at(1600), "usdt authorized"),
        prepared("send", "usdt request", SEAT_A, 1, "usdt send", 0, 3, TETHER, at(1600), "usdt prepared", data=usdt_transfer(w2, 5000000)),
        *sent("usdt request", SEAT_A, 1, "usdt send", at(1600), "usdt sent"),
        attempt("bump", "usdt request", SEAT_A, 2, w2, 5000000, 3, at(1601), "usdt bump 2"),
    ]
    usdt_bump_3 = lambda minutes: attempt("bump", "usdt request", SEAT_A, 3, w2, 5000000, 3, at(1601 + minutes), "usdt bump 3")
    stopped = [
        mk("rail_paused", {"cause": "node", "nonce": label_hex("nonce pause deposit_day usdt", 32), "operators": [], "rail": DD_USDT}, at(1505), name="pause dd usdt"),
        dd_over(5000000, 6, SB, "stopped B", at(1505), "stopped B", reason="rail_stopped"),
        balance(suspense, "USDT", 5000000, at(1505), name="stopped B balance"),
    ]
    replacement = lambda minutes: attempt("send", "btc request", SEAT_A, 2, w1, 20000, outpoints, at(sent_at + minutes), "btc replacement authorized")
    sweep_state = [
        mk("deposit_credited", {"block": block("credit B 2", 26403710), "identity": identity(3000000, 5, "ethereum", SB, TETHER, "credit B 2"), "occurrence": 1, "origin": [eth_address("owner wallet 2")], "rail": "USDT/ethereum"}, at(1595), SEAT_B),
        balance(SEAT_B, "USDT", 13000000, at(1595)),
    ]
    house_ops = lambda minutes: [
        mk("sweep_requested", {"amount": "3000000", "client_id": 7, "rail": "USDT/ethereum", "source": SB}, at(sent_at + minutes), jl.ledger_id("01", "USDT"), "sweep 5"),
        mk("top_up_requested", {"amount": str(10**15), "client_id": 8, "destination": SB, "rail": "ETH/ethereum", "sweep": Seq("sweep 4")}, at(sent_at + minutes), jl.ledger_id("01", "ETH"), "top-up 3"),
    ]
    raise_sepolia = lambda: [
        dd_limits_changed("raise sepolia nets", at(1521), five_limits(**raised)),
        dd_credit(80000000, 6, SA, "credit A 3", SEAT_A, at(1522), "credit A 3", net="ethereum-sepolia", rail="USDT/ethereum-sepolia"),
        balance(SEAT_A, "USDT", 100000000, at(1522)),
    ]
    over_sepolia = lambda: [
        dd_credit(1000000, 7, SA, "credit A 4", SEAT_A, at(1523), "credit A 4", net="ethereum-sepolia", rail="USDT/ethereum-sepolia"),
        balance(SEAT_A, "USDT", 101000000, at(1523)),
    ]
    refused = {
        "a rehearsal launch with the old 50 USDT caps": (dd, [], [launch_with(USDT={"day": "50000000", "exchange_day": "50000000", "net": "50000000"})], Z["launch"]),
        "a rehearsal launch with BTC's deposit_day 1 above its launch value": (dd, [], [launch_with(BTC={"deposit_day": "180001"})], Z["launch"]),
        "a rehearsal launch with BTC's day 1 below its launch value": (dd, [], [launch_with(BTC={"day": "1799999"})], Z["launch"]),
        "a rehearsal launch with the four keys": (dd, [], [fields("launch", limits=four(five_limits()))], Z["five"]),
        "a rehearsal limits_changed with the four keys": (dd, [end_with("raise nets")], [fields("raise nets", limits=four(five_limits(**raised)))], Z["five"]),
        "a rehearsal limits_changed with USDT's net 1 above its maximum": (dd, [end_with("raise nets")], [raise_with(USDT={"net": "250000001"})], Z["maximum"]),
        "a rehearsal limits_changed with USDT's deposit_day 1 above its maximum": (dd, [end_with("raise nets")], [raise_with(USDT={"deposit_day": "100000001"})], Z["maximum"]),
        "a rehearsal limits_changed with BTC's deposit_day 1 above its maximum": (dd, [end_with("raise nets")], [raise_with(BTC={"deposit_day": "270001"})], Z["maximum"]),
        "a rehearsal limits_changed with BTC's day 1 above its maximum": (dd, [end_with("raise nets")], [raise_with(BTC={"day": "2700001"})], Z["maximum"]),
        "a rehearsal limits_changed with a null BTC deposit_day": (dd, [end_with("raise nets")], [raise_with(BTC={"deposit_day": None})], Z["maximum"], [LIMITS_GRAMMAR]),
        "a rehearsal limits_changed with a negative BTC deposit_day": (dd, [end_with("raise nets")], [raise_with(BTC={"deposit_day": "-1"})], "limits_changed.limits has its type and grammar"),
        "a rehearsal limits_changed with a non-canonical BTC deposit_day": (dd, [end_with("raise nets")], [raise_with(BTC={"deposit_day": "0100"})], "limits_changed.limits has its type and grammar"),
        "a rehearsal limits_changed with a deposit_day for a gas asset": (dd, [end_with("raise nets")], [edit("raise nets", lambda s: s["body"]["limits"]["ETH"].update(deposit_day="1"))], LIMITS_GRAMMAR),
        "a rehearsal credit past deposit_day taken as a credit": (dd, [end_with("credit B 1")], [append(credit(5000000, 6, "credit A 3", at(1505), "credit A 3"), balance(SEAT_A, "USDT", 105000000, at(1505)))], Z["deposit_day"]),
        "a removed credit giving its deposit_day room back": (dd, [end_with("removal balance")], [append(credit(10000000, 6, "credit A 3", at(1510), "credit A 3"), balance(SEAT_A, "USDT", 70000000, at(1510)))], Z["deposit_day"]),
        "an over_limit entry while both net and deposit_day have room": (dd, [end_with("credit B 1")], [append(dd_over(5000000, 6, SB, "over B 1", at(1505), "over B 1"), balance(suspense, "USDT", 5000000, at(1505)))], OVER_LIMIT),
        "an over_limit entry from a stranger's origin past deposit_day": (dd, [end_with("credit B 1")], [append(put_origin(dd_over(5000000, 6, SA, "over A 3", at(1505), "over A 3"), eth_address("a stranger")), balance(suspense, "USDT", 5000000, at(1505)))], "a mainnet over_limit entry comes from an active owner-inventory origin"),
        "a credit out on the UTC day the account's room is used": (dd, [end_with("credit out suspense")], [put("credit out", time=at(1508)), put("credit out balance", time=at(1508)), put("credit out suspense", time=at(1508))], Z["credit_out"]),
        "a credit 1 above deposit_day under a stepped back time": (dd, [end_with("credit out suspense"), append(*stepped(90000000))], resize(96000000), Z["deposit_day"]),
        "a credit after a sweep gave no room back": (rehearsal, [end_with("sweep 1 completed balance"), append(*raise_sepolia())], [append(*over_sepolia())], Z["deposit_day"]),
        "a send prepared 61 minutes after its authorization": (main, [append(*bitcoin_withdrawal, send_prepared(59))], [put("btc prepared", time=at(sent_at + 61))], Z["age"]),
        "a recovery preparation without its final completion": (main, [append(*bitcoin_withdrawal, recovery_pause, send_prepared(61), *recovery_completed(61))], [drop("btc recovery completed", "btc recovery balance", "btc recovery house")], Z["r1x"]),
        "a recovery preparation whose final completion is in another transaction": (main, [append(*bitcoin_withdrawal, recovery_pause, send_prepared(61), *recovery_completed(61))], [end_with("btc prepared"), append(*recovery_completed(62))], Z["r1x"]),
        "a recovery completion whose balance block is written at another time": (main, [append(*bitcoin_withdrawal, recovery_pause, send_prepared(61), *recovery_completed(61))], [put("btc recovery balance", time=at(sent_at + 62)), put("btc recovery house", time=at(sent_at + 62))], Z["r1x"]),
        "a recovery completion whose house balance is written at another time": (main, [append(*bitcoin_withdrawal, recovery_pause, send_prepared(61), *recovery_completed(61))], [put("btc recovery house", time=at(sent_at + 62))], Z["r1x"]),
        "a recovery preparation broadcast after resume": (main, [append(*bitcoin_withdrawal, recovery_pause, send_prepared(61), *recovery_completed(61))], [append(recovery_resumed, recovery_broadcast)], Z["r1x_broadcast"]),
        "a replacement send authorized after 61 minutes": (main, [append(*bitcoin_withdrawal, cancel_authorized(61))], [append(replacement(61)), drop("btc cancel authorized")], Z["r2"], ["attempt_authorized follows the withdrawal_prepared state machine"]),
        "a request on a rail 61 minutes after an unprepared send": (main, [append(*bitcoin_withdrawal, *second_request(59))], [put("btc second request", time=at(sent_at + 61))], Z["r3"]),
        "a send prepared after a clock step back, expired by a record before the step": (main, [append(*bitcoin_withdrawal, *late_credit(59), send_prepared(30))], late(61), Z["age"]),
        "a request after a clock step back, its rail's send expired by a record before the step": (main, [append(*bitcoin_withdrawal, *late_credit(59), *second_request(30))], late(61), Z["r3"]),
        "a bump from in_flight 61 minutes after an unprepared bump": (main, [append(*usdt_in_flight, usdt_bump_3(59))], [put("usdt bump 3", time=at(1601 + 61))], Z["r2"]),
        "a rail_stopped entry while deposit_day has no room": (dd, [end_with("credit B 1"), append(*stopped)], [fields("stopped B", identity=identity(75000000, 6, DD_NET, SB, SEPOLIA_TOKEN, "stopped B")), fields("stopped B balance", available="75000000")], "a rail_stopped entry is a transfer every other rule would credit"),
    }
    taken = {
        "a credit under a stepped back time added to the newer day": (dd, [end_with("credit out suspense"), append(*stepped(90000000))]),
        "a cancel authorized and prepared long after an unprepared send": (main, [append(*bitcoin_withdrawal, cancel_authorized(120), cancel_prepared(200))]),
        "a mined expired send prepared while paused and completed": (main, [append(*bitcoin_withdrawal, recovery_pause, send_prepared(61), *recovery_completed(61))]),
        "a sweep and a top-up requested on a rail with an expired attempt": (main, [append(*bitcoin_withdrawal, *sweep_state, *house_ops(61))]),
        "a credit up to deposit_day after a sweep": (rehearsal, [end_with("sweep 1 completed balance"), append(*raise_sepolia())]),
        "a send authorized after a clock step back and prepared a minute later": (main, [append(*bitcoin_at(1500), prepared_at(1503))]),
        "a request on the rail after a clock step back while its unprepared send is a minute old": (main, [append(*bitcoin_at(1500), *second_request_at(1503))]),
        "a negative age: a send prepared after a clock step back to before its authorization": (main, [append(*bitcoin_withdrawal, prepared_at(sent_at - 30))]),
    }
    refused = {what: (*spec[:4], spec[4] if len(spec) > 4 else []) for what, spec in refused.items()}
    return refused, taken


def gas_credit_problems():
    jl = modules()[0]
    eth_in = mk("deposit_credited", {"block": block("eth credit", 26403790), "identity": identity(10**15, 9, DD_NET, ANVIL_ADDRESSES[1], None, "eth credit"), "occurrence": 1, "origin": [eth_address("owner wallet 2")], "rail": DD_ETH}, at(1504), SEAT_A, "eth credit")
    doc = pilot_mutated("rehearsal_deposit_day", end_with("credit B 1"), append(eth_in))()
    journal = jl.Journal("gas credit", stage=jl.MAINNET_FILE_STAGE)
    with contextlib.redirect_stdout(io.StringIO()):
        jl.run(journal, doc["journals"][PILOT_JOURNALS.index("rehearsal_deposit_day")]["lines"])
    counted = sorted({asset for _, asset in journal.replay.deposit_daily})
    return [] if counted == ["USDT"] else [f"replay counts {counted} toward deposit_day after a USDT credit and an ETH credit, not USDT alone (plan 1zs, BTC and USDT only)"]


def put_origin(record, origin):
    record = copy.deepcopy(record)
    record["body"]["origin"] = [origin]
    return record


CONFIRMED = {"stage": 0, "refused": 0, "taken": 0, "mainnet refused": 0, "mainnet taken": 0, "more than one check": 0, "pilot-eth refused": 0, "pilot-eth taken": 0, "kill-switch refused": 0, "kill-switch taken": 0}


def pilot_eth_taken(path):
    r = oracle([str(LINES), str(LINES_FORMAT_2), str(LINES_MAINNET), str(LINES_FAUCET), str(path)])
    if r.returncode == 0:
        return None
    return [line for line in r.stdout.splitlines() if line.startswith("FAIL")][:3] or r.stderr.strip().splitlines()[-1:]


def market(**changes):
    def change(record):
        record["body"]["markets"]["BTC-USDT"].update(changes)
    return change


def with_deposit_day(record):
    for asset, entry in record["body"]["limits"].items():
        entry["deposit_day"] = entry["day"] if asset in ("BTC", "USDT") else None


def as_rejection(reason):
    def change(record):
        record["kind"] = "order_rejected"
        record["body"]["reason"] = reason
    return change


def as_acceptance(record):
    record["kind"] = "order_accepted"
    del record["body"]["reason"]


def new_limits_change(markets):
    def build(doc):
        lines = doc["journals"][0]["lines"]
        at = first(lines, "limits_changed", 1)
        record = json.loads(lines[at]["line"])
        unsigned = {"limits": record["body"]["limits"], "markets": markets(doc), "nonce": "5d" * 16}
        made = {"account": None, "body": signed_as(doc, b"fbx-limits-changed-v1", unsigned), "kind": "limits_changed", "fmt": 2, "gen": record["gen"], "time": record["time"], "prev": ""}
        return insert_after(doc, at, [made])
    return build


def in_force_markets(doc):
    return json.loads(doc["journals"][0]["lines"][first(doc["journals"][0]["lines"], "limits_changed")]["line"])["body"]["markets"]


def launch_markets(markets):
    def build(doc):
        return plant(doc, 1, "launch", lambda r: r["body"].update(markets=markets))
    return build


def refused(path_1, path_2, fragment):
    r = oracle([str(path_1), str(path_2)])
    if "Traceback" in r.stderr:
        return f"the oracle crashed: {r.stderr.strip().splitlines()[-1]}"
    if r.returncode == 0:
        return "taken"
    if not any(line.startswith("FAIL") and fragment in line for line in r.stdout.splitlines()):
        named = [line for line in r.stdout.splitlines() if line.startswith("FAIL")][:2]
        return f"refused, but not by the check naming {fragment!r}: {named}"
    CONFIRMED["refused"] += 1
    return None


def failing_checks(paths):
    r = oracle(paths)
    if "Traceback" in r.stderr:
        return None, f"the oracle crashed: {r.stderr.strip().splitlines()[-1]}"
    if r.returncode == 0:
        return None, "taken"
    return {line.split(": ", 1)[1] for line in r.stdout.splitlines() if line.startswith("FAIL ")}, None


def refused_exactly(paths, fragment, also=()):
    failing, outcome = failing_checks(paths)
    if outcome:
        return outcome
    names = [fragment, *also]
    missing = [n for n in names if not any(n in f for f in failing)]
    others = sorted(f for f in failing if not any(n in f for n in names))
    if missing or others:
        return f"refused, but not by exactly the checks named: missing {missing}, also failing {others}"
    CONFIRMED["mainnet refused"] += 1
    CONFIRMED["more than one check"] += bool(also)
    return None


def refused_mainnet(path, fragment, also=()):
    return refused_exactly([LINES, LINES_FORMAT_2, path], fragment, also)


def refused_only(path_1, path_2, fragment):
    outcome = refused(path_1, path_2, fragment)
    if outcome:
        return outcome
    r = oracle([str(path_1), str(path_2)])
    others = [line for line in r.stdout.splitlines() if line.startswith("FAIL") and fragment not in line]
    return f"refused by other checks too: {others[:2]}" if others else None


def cross_rail_nonce_checks():
    jl, _, _ = modules()
    failures = []
    for first, second, nonce in [("USDT/ethereum", "ETH/ethereum", 7), ("ETH/ethereum", "USDT/ethereum", 7), ("USDT/ethereum", "ETH/ethereum", 8)]:
        replay = jl.Replay()
        address = ADDRESSES["eth house"]
        destination = ADDRESSES["W2"]
        for rail in (first, second):
            replay.house_addresses.add((rail, address, rail.split("/")[0]))
            replay.wallets[(rail, destination)] = {"state": "active"}
        for ident, rail, number in [(1, first, 7), (2, second, nonce)]:
            body = {"rail": rail, "to": destination, "amount": "1", "fee": "0"}
            replay.withdrawals[ident] = jl.Withdrawal(SEAT_A, body)
            terms = {"amount": "1", "attempt": 1, "destination": destination, "fence": 1, "id": ident, "inputs_or_nonce": number, "kind": "send"}
            checks = {}
            replay.on_attempt_authorized(checks, {"seq": ident}, terms, SEAT_A, None)
            bad = {name for name, ok in checks.items() if not ok}
            expected = {name for name in checks if "an authorized attempt reserves no outpoint or nonce" in name} if ident == 2 and nonce == 7 else set()
            if bad != expected:
                failures.append((first, second, nonce, bad, expected))
    return failures


def snapshot_pilot_problems():
    jl, _, _ = modules()
    journal = jl.Journal("snapshot plant", stage=jl.MAINNET_FILE_STAGE)
    lines = json.loads(MAINNET.read_text())["journals"][0]["lines"]
    with contextlib.redirect_stdout(io.StringIO()):
        failed = jl.run(journal, lines)
    if failed:
        return ["mainnet replay failed before snapshot plants"]
    state = json.loads((HERE / "snapshot_encoding_4_mainnet_state.json").read_text())
    plants = {
        "snapshot owner wallets match replay": lambda s: s["pilot"]["owner_wallets"][0][2].update(state="active"),
        "snapshot enrolment matches replay": lambda s: s["pilot"]["enrolled"][0].__setitem__(1, "f1" * 16),
        "snapshot rail flags match replay": lambda s: s["pilot"]["rail_flags"][0][1].update(paused=True),
        "snapshot house records match replay": lambda s: s["pilot"]["house_records"][0][3].update(seq=7),
        "snapshot authorizations match replay": lambda s: s["pilot"]["authorizations"][0][2].update(fence=1),
        "snapshot fence matches replay": lambda s: s["pilot"].update(highest_fence=4),
        "snapshot resolutions match replay": lambda s: s["custody"]["withdrawals"][1][1]["resolutions"][0].update(untouched=False),
        "snapshot broadcasts match replay": lambda s: s["custody"]["withdrawals"][0][1]["newest_broadcast"][0].__setitem__(1, "unknown"),
        "snapshot origins match replay": lambda s: s["custody"]["dispositions"][0][1].update(inventory_origin=False),
        "snapshot limits match replay": lambda s: s["limits"][0].__setitem__(2, 1),
    }
    failures = []
    baseline = jl.snapshot_pilot_checks(journal, state)
    if not all(baseline.values()):
        failures.append(f"snapshot baseline: {[k for k, v in baseline.items() if not v]}")
    for expected, plant in plants.items():
        changed = copy.deepcopy(state)
        plant(changed)
        checks = jl.snapshot_pilot_checks(journal, changed)
        refused = {name for name, ok in checks.items() if not ok}
        if refused != {expected}:
            failures.append(f"snapshot plant {expected}: refused by {refused}")
    return failures


def rehearsal_snapshot_problems():
    jl, _, _ = modules()
    state = json.loads((HERE / "snapshot_encoding_4_rehearsal_state.json").read_text())
    doc = json.loads(PILOT_ETH.read_text())
    failures = []
    for i, name in enumerate(PILOT_JOURNALS):
        journal = jl.Journal(f"rehearsal snapshot {name}", stage=jl.MAINNET_FILE_STAGE)
        with contextlib.redirect_stdout(io.StringIO()):
            failed = jl.run(journal, doc["journals"][i]["lines"])
        if failed:
            failures.append(f"{name} replay failed before the rehearsal snapshot checks")
            continue
        checks = jl.snapshot_pilot_checks(journal, state)
        if name == "rehearsal_deposit_day":
            rehearsal = journal
            if not all(checks.values()):
                failures.append(f"rehearsal snapshot baseline: {[k for k, v in checks.items() if not v]}")
        elif all(checks.values()):
            failures.append(f"the rehearsal fixture matches {name}'s replay too")
    plants = {
        "snapshot owner wallets match replay": lambda s: s["pilot"]["owner_wallets"][0][2].update(state="pending"),
        "snapshot house records match replay": lambda s: s["pilot"]["house_records"][0][3].update(seq=7),
        "snapshot authorizations match replay": lambda s: s["pilot"]["authorizations"][0][2].update(fence=1),
        "snapshot deposit_day and deposit_daily match replay": lambda s: s["pilot"]["deposit_daily"][0].__setitem__(3, 1),
    }
    for expected, plant in plants.items():
        changed = copy.deepcopy(state)
        plant(changed)
        refused = {name for name, ok in jl.snapshot_pilot_checks(rehearsal, changed).items() if not ok}
        if refused != {expected}:
            failures.append(f"rehearsal snapshot plant {expected}: refused by {refused}")
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        jl.check_pilot_eth(PILOT_ETH)
    lines = out.getvalue().splitlines()
    if "PASS rehearsal snapshot fixture: encoded bytes and digest match" not in lines:
        failures.append("the line checker does not compare the rehearsal fixture's bytes")
    named = {line.split(" snapshot ")[0] for line in lines if " snapshot snapshot_encoding_4_rehearsal_state.json: " in line}
    if named != {"PASS pilot-eth journal rehearsal_deposit_day"}:
        failures.append(f"the line checker applies the rehearsal fixture to {sorted(named)}, not rehearsal_deposit_day alone")
    return failures


HOUSE_CUTS = (("house", "mainnet_usdt", "sweep 2 execution failed balance"), ("rehearsal_house", "rehearsal_sepolia", "sweep 4 execution reopened balance"))
EARLY_ZR_CUT = 29
MAINNET_CUTS = (("mainnet_early", 29), ("mainnet", 48))
REHEARSAL_CUT = ("rehearsal", "rehearsal_deposit_day", 40)


def replay_state(journal, seq):
    """The encoding-4 state of `journal` at `seq` in plan 1zr's form of the `pilot` map, every value
    taken from the line checker's replay and the records, as the house fixtures are written."""
    jl = modules()[0]
    replay = next(s[0] for (g, n), s in journal.states.items() if n == seq)
    records = sorted((r for (g, n), r in journal.records.items() if n <= seq and (g, n) not in journal.orphaned), key=lambda r: r["seq"])
    seqs = {r["seq"]: r for r in records}
    position = {"gen": seqs[seq]["gen"], "seq": seq}
    gen = journal.generations[position["gen"]]
    launch = next(r for r in records if r["kind"] == "launch")
    epoch = datetime.datetime(1970, 1, 1)
    since = lambda at: (at - epoch) // datetime.timedelta(microseconds=1)
    micros = lambda time: since(jl.instant(time))
    pos = lambda n: {"gen": seqs[n]["gen"], "seq": n}
    zr = jl.replay_zr(journal, replay, records, seqs, pos, micros, position)
    signed_ = lambda n: [n < 0, abs(n)]
    wallets = []
    for (rail, addr), w in sorted(replay.wallets.items()):
        events = [{"kind": r["kind"].removeprefix("owner_wallet_"), "position": pos(r["seq"]), "recovery": r["body"].get("recovery")} for r in records if r["kind"] in ("owner_wallet_added", "owner_wallet_removed", "owner_wallet_confirmed") and (r["body"]["rail"], r["body"]["address"]) == (rail, addr)]
        wallets.append([rail, addr, {"state": w["state"], "active_at": micros(w["active_at"]), "added_time": micros(w["added"]), "time_high": since(w["high"]), "recovery": w["recovery"] if w["state"] == "suspended" else None, "events": events}])
    auths = []
    for wid, w in sorted(replay.withdrawals.items()):
        live = replay.live_attempts(w) if w.state not in ("completed", "failed", "cancelled") else set()
        for n, a in sorted(w.authorized.items()):
            entry = next(r for r in records if r["kind"] == "attempt_authorized" and r["body"]["id"] == wid and r["body"]["attempt"] == n)
            auths.append([wid, n, {"kind": a["kind"], "destination": a["destination"], "amount": int(a["amount"]), "inputs_or_nonce": a["inputs_or_nonce"], "fence": a["fence"], "position": pos(entry["seq"]), "time": since(w.auth_time[n]), "time_high": since(w.auth_high[n]), "live": n in live}])
    caps = [[a, int(replay.deposit_day_cap(a))] for a in ("BTC", "USDT") if replay.deposit_day_cap(a) is not None]
    dispositions = []
    for identity, d in sorted(replay.dispositions.items()):
        body = next(r for r in reversed(records) if r["kind"] in jl.DISPOSITIONS and jl.canonical(r["body"]["identity"]) == identity and r["body"]["occurrence"] == d["occurrence"])["body"]
        origin = body.get("origin")
        dispositions.append([identity, {"occurrence": d["occurrence"], "kind": d["kind"], "account": d["account"] if d["kind"] not in ("foreign", "quarantined") else None, "asset": d["asset"] if d["kind"] != "foreign" else None, "block": body["block"], "live": d["live"], "credited_to": d["credited_to"], "rail": d["rail"], "reason": d["reason"], "origin": origin, "inventory_origin": d["inventory_origin"] if origin is not None else None}])
    users = []
    for wid, w in sorted(replay.withdrawals.items()):
        if not w.house:
            users.append([wid, {"account": w.account, "rail": w.rail, "to": w.to, "amount": w.amount, "fee": w.fee, "client_id": seqs[wid]["body"]["client_id"], "state": w.state, **zr["withdrawals"][wid]}])
    opened = sorted(r["account"] for r in records if r["kind"] == "account_opened")
    last_seal = max((r["seq"] for r in records if r["kind"] == "seal"), default=0)
    last_skip = max((r["seq"] for r in records if r["kind"] in ("seal", "seal_skipped")), default=0)
    recovery = next((r for r in reversed(records) if r["kind"] == "region_loss_recovery" and r["seq"] > last_skip), None)
    def funds(account):
        btc, usdt = replay.balance_of(account, "BTC"), replay.balance_of(account, "USDT")
        return {"btc_available": max(btc[0], 0), "btc_reserved": btc[2], "usdt_available": max(usdt[0], 0), "usdt_reserved": usdt[2]}
    m = lambda x: None if x is None else [[book, v["max_lots"], v["max_open"], v["max_price"], int(v["max_value"]), v["min_price"]] for book, v in sorted(x.items())]
    return {
        "format": 4, "position": position, "hash": journal.hashes[(position["gen"], seq)], "rule_version": replay.version, "record_format": 2,
        "assets": copy.deepcopy(jl.snapshot_encoding_4.ASSETS),
        "rails": [{"rail": r["rail"], "minimum": int(r["minimum"]), "token": r["token"]} for _, r in sorted(gen.rails.items())],
        "operators": sorted(launch["body"]["operators"]),
        "limits": [[a, *replay.limits[a][:4]] for a in sorted(replay.limits)],
        "markets": m(replay.markets), "markets_next": m(replay.markets_next),
        "terms": {k: (2 if k == "rule_version" else v) for k, v in jl.snapshot_encoding_4.TERMS},
        "book": {
            "engine": {"accounts": [[a, {"funds": funds(a), "faucet_day": None, "answers": []}] for a in opened], "live": [], "gone": [], "rotation": [], "opened_this_batch": sorted(r["account"] for r in records if r["kind"] == "account_opened" and r["seq"] > last_seal), "sealed": None, "queued": [], "fee_account": 0},
            "batches": [], "sealed": None, "reference": None, "placed": [], "last_clear": None, "last_scheduled": None, "recovered_at": None if recovery is None else micros(recovery["time"]), "launched_at": micros(launch["time"]),
        },
        "custody": {
            "ledgers": [[a, signed_(v[0])] for (a, asset), v in sorted(replay.bal.items()) if a in jl.LEDGERS and jl.LEDGERS[a][0] in ("01", "02") and v[0]],
            "held": [[a, asset, v[1]] for (a, asset), v in sorted(replay.bal.items()) if a not in jl.LEDGERS and v[1]],
            "debt": [[a, asset, -v[0]] for (a, asset), v in sorted(replay.bal.items()) if a not in jl.LEDGERS and v[0] < 0],
            "fees": [],
            "daily": [[a, asset, {"day": day, "amount": amount}] for (a, asset), (day, amount) in sorted(replay.daily.items())],
            "exchange_daily": [[asset, {"day": day, "amount": amount}] for asset, (day, amount) in sorted(replay.exchange_daily.items())],
            "addresses": [[a, rail, address] for (a, rail), address in sorted(replay.addresses.items())],
            "house_addresses": [list(h) for h in sorted(replay.house_addresses)],
            "dispositions": dispositions,
            "withdrawals": users,
            "client_ids": sorted([w["account"], w["client_id"], wid] for wid, w in users),
            "cursors": [[rail, feed, block] for (rail, feed), block in sorted(replay.cursors.items())],
            "nonces": sorted(replay.nonces),
            "reconciled": [],
            "paused": sorted(replay.paused),
            "baseline": [[a, v] for a, v in sorted(replay.base.items()) if v],
            "adjusted": [[a, signed_(v)] for a, v in sorted(replay.adjusted.items()) if v],
            "flow": [[a, v] for a, v in sorted(replay.flow.items()) if v],
            "net": [[a, signed_(v)] for a, v in sorted(replay.net.items()) if v],
        },
        "keys": {"entries": [], "creation_operations": []},
        "confirmed": {"last": None, "unconfirmed": None},
        "pilot": {
            "owner_wallets": wallets,
            "enrolled": sorted([[seat, account] for account, seat in replay.enrolled.items()]),
            "rail_flags": [[rail, {flag: flag in replay.flags_of(rail) for flag in ("paused", "closing", "funding_stop")}] for rail in sorted(gen.rails)],
            "house_records": sorted([r["body"]["rail"], r["body"]["address"], r["body"]["asset"], pos(r["seq"])] for r in records if r["kind"] == "house_address"),
            "authorizations": auths,
            "highest_fence": replay.fence or None,
            "launch_hash": journal.launch_hash,
            "house_operations": zr["house_operations"], "executions": zr["executions"], "indices": zr["indices"], "sender_nonces": zr["sender_nonces"],
            "clock_high": since(replay.clock_high),
            "deposit_day": caps,
            "deposit_daily": [[account, asset, {"day": day}, amount] for (account, asset), (day, amount) in sorted(replay.deposit_daily.items()) if amount] if caps else [],
            "kill_switches": jl.switch_state(replay),
            "switch_nonces": {"stop": sorted(replay.stop_nonces), "resume": sorted(replay.resume_nonces)},
            "held": copy.deepcopy(replay.held),
            "certification_profile": gen.profile,
        },
    }


def snapshot_fixtures():
    """Each new-form fixture's state as the line checker's replay gives it: the two house cuts of
    the pilot-eth vectors, the mainnet journal's records 29 and 48 and the rehearsal journal's
    record 40 (plan 1zs slice 15 part 3, merge B, row 53), and record 29 again as A1's copy, which
    must stay byte for byte the early cut."""
    jl = modules()[0]
    doc = json.loads(PILOT_ETH.read_text())
    out = {}
    for fixture, name, label in HOUSE_CUTS:
        specs = pilot_specs(name)
        seq = find(specs, label) + 1
        journal = jl.Journal(f"{fixture} snapshot", stage=jl.MAINNET_FILE_STAGE)
        with contextlib.redirect_stdout(io.StringIO()):
            jl.run(journal, doc["journals"][PILOT_JOURNALS.index(name)]["lines"][:seq])
        out[fixture] = replay_state(journal, seq)
    mainnet = json.loads(LINES_MAINNET.read_text())
    for fixture, seq in MAINNET_CUTS:
        journal = jl.Journal(f"{fixture} snapshot", stage=jl.MAINNET_FILE_STAGE)
        with contextlib.redirect_stdout(io.StringIO()):
            jl.run(journal, mainnet["journals"][0]["lines"][:seq])
        out[fixture] = replay_state(journal, seq)
    out["mainnet_early_zr"] = out["mainnet_early"]
    fixture, name, seq = REHEARSAL_CUT
    journal = jl.Journal(f"{fixture} snapshot", stage=jl.MAINNET_FILE_STAGE)
    with contextlib.redirect_stdout(io.StringIO()):
        jl.run(journal, doc["journals"][PILOT_JOURNALS.index(name)]["lines"][:seq])
    out[fixture] = replay_state(journal, seq)
    out["nonce_control"] = nonce_control()
    return out


def nonce_control():
    """The testnet4 and Sepolia journal at its sweep 2's send: seat A's sweep and the house's user
    withdrawal each hold nonce 1 live on ethereum-sepolia (plan 1zr check 5: a nonce per sender)."""
    jl = modules()[0]
    doc = json.loads(PILOT_ETH.read_text())
    name = "rehearsal_sepolia"
    seq = find(pilot_specs(name), "sweep 2 sent") + 1
    journal = jl.Journal("nonce control", stage=jl.MAINNET_FILE_STAGE)
    with contextlib.redirect_stdout(io.StringIO()):
        jl.run(journal, doc["journals"][PILOT_JOURNALS.index(name)]["lines"][:seq])
    return replay_state(journal, seq)


def write_snapshot_fixtures():
    for fixture, state in {**snapshot_fixtures(), **kill_switch_fixtures()}.items():
        if fixture == "mainnet_early_zr":
            continue
        path = HERE / f"snapshot_encoding_4_{fixture}_state.json"
        path.write_text(json.dumps(state, indent=2) + "\n")
        r = subprocess.run([sys.executable, "-I", str(HERE / "snapshot_encoding_4.py"), str(path), str(HERE / f"snapshot_encoding_4_{fixture}.hex")], capture_output=True, text=True)
        print(r.stdout.strip() or r.stderr.strip())


def house_snapshot_problems():
    jl = modules()[0]
    failures = []
    try:
        built = snapshot_fixtures()
    except AttributeError as e:
        return [f"the line checker gives no plan 1zr replay values: {e}"]
    early, copy_of_early = (HERE / "snapshot_encoding_4_mainnet_early.hex").read_text(), (HERE / "snapshot_encoding_4_mainnet_early_zr.hex").read_text()
    if early != copy_of_early:
        failures.append("snapshot_encoding_4_mainnet_early.hex is not byte for byte A1's snapshot_encoding_4_mainnet_early_zr.hex")
    for fixture in ("house", "rehearsal_house", "mainnet_early", "mainnet", "mainnet_early_zr", "rehearsal", "nonce_control"):
        if json.loads((HERE / f"snapshot_encoding_4_{fixture}_state.json").read_text()) != built[fixture]:
            failures.append(f"snapshot_encoding_4_{fixture}_state.json is not the line checker's replay: run python3 -I check/journal_lines_selftest.py --write-snapshots")
    doc = json.loads(PILOT_ETH.read_text())
    zr_checks = ["snapshot house operations match replay", "snapshot executions match replay", "snapshot indices match replay", "snapshot sender nonces match replay", "snapshot receipt gas matches replay"]
    def op(s, kind, n=0):
        return [o for _, o in s["pilot"]["house_operations"] if o["kind"] == kind][n]
    plants = {
        "house": {
            "snapshot house operations match replay": lambda s: op(s, "sweep", 1).update(amount=op(s, "sweep", 1)["amount"] + 1),
            "snapshot executions match replay": lambda s: s["pilot"]["executions"][0][3].update(state_before="sending"),
            "snapshot indices match replay": lambda s: s["pilot"]["indices"][0].__setitem__(1, s["pilot"]["indices"][0][1] + 1),
            "snapshot sender nonces match replay": lambda s: s["pilot"]["sender_nonces"][0].__setitem__(2, s["pilot"]["sender_nonces"][0][2] + 1),
            "snapshot receipt gas matches replay": lambda s: op(s, "sweep")["completions"][-1]["gas"].update(used=op(s, "sweep")["completions"][-1]["gas"]["used"] * 2, effective_price=op(s, "sweep")["completions"][-1]["gas"]["effective_price"] // 2),
        },
        "rehearsal_house": {
            "snapshot house operations match replay": lambda s: op(s, "top_up", 1).update(state="in_flight"),
            "snapshot executions match replay": lambda s: s["pilot"]["executions"][-1][3].update(untouched=not s["pilot"]["executions"][-1][3]["untouched"]),
            "snapshot indices match replay": lambda s: s["pilot"]["indices"].clear(),
            "snapshot sender nonces match replay": lambda s: s["pilot"]["sender_nonces"].pop(),
            "snapshot receipt gas matches replay": lambda s: op(s, "top_up", 1)["failures"][0]["proof"][0]["spenders"][0].update(gas=None),
        },
    }
    for fixture, name, _ in HOUSE_CUTS:
        state = json.loads((HERE / f"snapshot_encoding_4_{fixture}_state.json").read_text())
        journal = jl.Journal(f"{fixture} snapshot", stage=jl.MAINNET_FILE_STAGE)
        with contextlib.redirect_stdout(io.StringIO()):
            failed = jl.run(journal, doc["journals"][PILOT_JOURNALS.index(name)]["lines"])
        if failed:
            failures.append(f"{name} replay failed before the {fixture} snapshot checks")
            continue
        checks = jl.snapshot_pilot_checks(journal, state)
        missing = [c for c in zr_checks if c not in checks]
        if missing or not all(checks.values()):
            failures.append(f"{fixture} snapshot baseline: missing {missing}, failing {[k for k, v in checks.items() if not v]}")
            continue
        for expected, plant in plants[fixture].items():
            changed = copy.deepcopy(state)
            plant(changed)
            refused = {k for k, ok in jl.snapshot_pilot_checks(journal, changed).items() if not ok}
            if refused != {expected}:
                failures.append(f"{fixture} snapshot plant {expected}: refused by {refused}")
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        jl.check_pilot_eth(PILOT_ETH)
        jl.check_mainnet(LINES_MAINNET)
    lines = out.getvalue().splitlines()
    for line in ("PASS house snapshot fixture: encoded bytes and digest match", "PASS rehearsal house snapshot fixture: encoded bytes and digest match"):
        if line not in lines:
            failures.append(f"the line checker does not print {line!r}")
    for journal, fixture in (("pilot-eth journal mainnet_usdt", "house"), ("pilot-eth journal rehearsal_sepolia", "rehearsal_house"), ("mainnet journal 1", "mainnet_early_zr")):
        for check in zr_checks:
            line = f"PASS {journal} snapshot snapshot_encoding_4_{fixture}_state.json: {check}"
            if line not in lines:
                failures.append(f"the line checker does not print {line!r}")
    return failures


def faucet_refused(doc, fragment):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "faucet.json"
        path.write_text(json.dumps(doc))
        failing, outcome = failing_checks([LINES, LINES_FORMAT_2, LINES_MAINNET, path])
    if outcome:
        return outcome
    if not any(fragment in f for f in failing):
        return f"refused, but not by the check naming {fragment!r}: {sorted(failing)[:2]}"
    CONFIRMED["refused"] += 1
    return None


def switch_problems():
    found = []

    def snapshot(gen, time, covers_seq, encoding, seq, digest):
        return {"account": None, "body": {"covers_gen": gen, "covers_seq": covers_seq, "digest": digest, "format": encoding}, "fmt": 2, "gen": gen, "kind": "snapshot", "prev": "", "seq": seq, "time": time}

    def appended(doc, journal, encoding, digest):
        out = copy.deepcopy(doc)
        lines = out["journals"][journal]["lines"]
        tail = json.loads(lines[-1]["line"])
        lines.append({"line": canonical(snapshot(tail["gen"], tail["time"], tail["seq"], encoding, tail["seq"] + 1, digest)), "hash": ""})
        out["journals"][journal]["lines"] = rechain(lines, len(lines) - 1)
        return out

    def checked(doc):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "switch.json"
            path.write_text(json.dumps(doc))
            return failing_checks([LINES, path])

    def checked_format_1(items):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "switch-format-1.json"
            path.write_text(json.dumps(items))
            return failing_checks([path, LINES_FORMAT_2])

    fragment = "a snapshot names its format's encoding"
    doc = json.loads(LINES_FORMAT_2.read_text())
    failing, outcome = failing_checks([LINES, LINES_FORMAT_2])
    if outcome != "taken":
        found.append(f"the published format-2 vectors, which hold the switch, are {outcome or 'refused'}: {sorted(failing or [])[:2]}")
    control = copy.deepcopy(doc)
    control["journals"][1]["lines"] = control["journals"][1]["lines"][:2]
    failing, outcome = checked(appended(control, 1, 4, "cd" * 32))
    if outcome != "taken":
        found.append(f"an encoding-4 snapshot before any switch is {outcome or 'refused'}")
    failing, outcome = checked(appended(doc, 2, 4, "ef" * 32))
    if outcome is not None:
        found.append(f"an encoding-4 snapshot after the switch is {outcome}")
    elif not any(fragment in f for f in failing):
        found.append(f"an encoding-4 snapshot after the switch is refused by other checks only: {sorted(failing)[:2]}")
    fmt1 = json.loads(LINES.read_text())
    tail = json.loads(fmt1[-1]["line"])
    record = snapshot(tail["gen"], tail["time"], tail["seq"], 5, tail["seq"] + 1, "ab" * 32)
    record["fmt"] = 1
    fmt1.append({"line": canonical(record), "hash": ""})
    failing, outcome = checked_format_1(rechain(fmt1, len(fmt1) - 1))
    if outcome is not None:
        found.append(f"an encoding-5 snapshot under format 1 is {outcome}")
    elif not any(fragment in f for f in failing):
        found.append(f"an encoding-5 snapshot under format 1 is refused by other checks only: {sorted(failing)[:2]}")
    for encoding in (1, 2, 3):
        failing, outcome = checked(appended(doc, 2, encoding, "a1" * 32))
        if outcome is not None:
            found.append(f"an encoding-{encoding} snapshot under format 2 is {outcome}")
        elif not any(fragment in f for f in failing):
            found.append(f"an encoding-{encoding} snapshot under format 2 is refused by other checks only: {sorted(failing)[:2]}")
    cut = copy.deepcopy(doc)
    lines = cut["journals"][2]["lines"]
    switch = json.loads(lines[2]["line"])
    parent = json.loads(lines[1]["line"])
    recovery = {"account": None, "body": {"orphaned": [f"{switch['gen']}/{switch['seq']:020d}"], "parent_gen": parent["gen"], "parent_hash": lines[1]["hash"], "parent_seq": parent["seq"]}, "fmt": 2, "gen": "e" * 32, "kind": "region_loss_recovery", "prev": lines[1]["hash"], "seq": parent["seq"] + 1, "time": switch["time"]}
    lines.append({"line": canonical(recovery), "hash": ""})
    lines.append({"line": canonical(snapshot("e" * 32, switch["time"], parent["seq"] + 1, 4, parent["seq"] + 2, "ef" * 32)), "hash": ""})
    cut["journals"][2]["lines"] = rechain(lines, 3)
    failing, outcome = checked(cut)
    if outcome != "taken":
        found.append(f"an encoding-4 snapshot after a recovery cut before the switch is {outcome or 'refused'}: {sorted(failing or [])[:2]}")
    return found


def faucet_assets_problems():
    doc = json.loads(LINES_FAUCET.read_text())
    problems = []
    failing, outcome = failing_checks([LINES, LINES_FORMAT_2, LINES_MAINNET, LINES_FAUCET])
    if outcome != "taken":
        problems.append(f"the faucet vectors are refused: {outcome or sorted(failing)[:3]}")
    claim_on_closed = copy.deepcopy(doc)
    lines = claim_on_closed["journals"][1]["lines"]
    last = json.loads(lines[-1]["line"])
    credit = json.loads(doc["journals"][0]["lines"][first(doc["journals"][0]["lines"], "faucet_credit")]["line"])
    credit.update(gen=last["gen"], seq=last["seq"] + 1)
    lines.append({"line": canonical(credit), "hash": ""})
    claim_on_closed["journals"][1]["lines"] = rechain(lines, len(lines) - 1)
    credits = "the faucet credits"
    listed = "faucet_assets, if present"
    both = [{"amount": "10000000", "asset": "BTC"}, {"amount": "10000000000", "asset": "USDT"}]
    for name, mutated, fragment in [
        ("a claim crediting BTC too on terms listing USDT", plant(doc, 0, "faucet_credit", setter(["body", "credits"], both)), credits),
        ("a claim on terms whose list is empty", claim_on_closed, credits),
        ("a USDT-only claim on terms without a list", plant(doc, 0, "launch", deleter(["body", "faucet_assets"])), credits),
        ("a launch listing ETH", plant(doc, 0, "launch", setter(["body", "faucet_assets"], ["ETH"])), listed),
        ("a launch listing USDT twice", plant(doc, 0, "launch", setter(["body", "faucet_assets"], ["USDT", "USDT"])), listed),
        ("a launch listing USDT before BTC", plant(doc, 0, "launch", setter(["body", "faucet_assets"], ["USDT", "BTC"])), listed),
        ("a launch whose list is null", plant(doc, 0, "launch", setter(["body", "faucet_assets"], None)), listed),
        ("an upgrade listing TRX", plant(doc, 2, "format_upgrade", setter(["body", "faucet_assets"], ["TRX"])), listed),
    ]:
        outcome = faucet_refused(mutated, fragment)
        if outcome:
            problems.append(f"{name}: {outcome}")
    return problems


def stage_form(form, parts=("seat", "house", "completion", "resolution")):
    specs = mainnet_specs()
    for spec in specs:
        if form == "S1" and "seat" in parts and spec["kind"] == "deposit_address":
            spec["form"] = "S1"
        if form == "S1" and "house" in parts and spec["kind"] == "house_address":
            spec["form"] = "S1"
        if not (form == "final" and "completion" in parts) and spec["kind"] == "withdrawal_completed":
            del spec["body"]["gas"]
            spec["legacy"] = True
        if not (form == "final" and "resolution" in parts) and spec["kind"] == "attempt_resolved":
            del spec["body"]["gas"], spec["body"]["network_fee"]
            spec["legacy"] = True
    return specs


def stage_outcome(doc, stage):
    jl = modules()[0]
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        fails = jl.run_doc(doc, ["mainnet journal 1"], stage=stage)
    return fails, [line.split(": ", 1)[1] for line in out.getvalue().splitlines() if line.startswith("FAIL")]


def stage_problems():
    jl = modules()[0]
    found = []
    if jl.STAGES != ("S1", "S2", "final") or jl.MAINNET_FILE_STAGE not in jl.STAGES:
        return [f"the stages are {jl.STAGES} and the mainnet vectors' stage {jl.MAINNET_FILE_STAGE}"]
    forms = {form: stage_form(form) for form in jl.STAGES}
    forms.update({
        "S1 seat addresses beside S2 house addresses": stage_form("S1", ("seat",)),
        "S1 house addresses beside S2 seat addresses": stage_form("S1", ("house",)),
        "final completions beside S2 resolutions": stage_form("final", ("completion",)),
        "final resolutions beside S2 completions": stage_form("final", ("resolution",)),
    })
    for form, specs in forms.items():
        doc = mainnet_doc(specs)
        for stage in jl.STAGES:
            fails, named = stage_outcome(doc, stage)
            if form == stage and fails:
                found.append(f"stage {stage} refuses its own form: {named[:3]}")
            elif form != stage and (not fails or "has exactly its fields" not in named[0]):
                found.append(f"stage {stage} takes the form {form}, or refuses it first by another check than a kind's fields: {named[:1]}")
            else:
                CONFIRMED["stage"] += 1
    usdt_house, eth_house = jl.ledger_id("01", "USDT"), jl.ledger_id("01", "ETH")
    later = {
        "a sweep_requested": mk("sweep_requested", {"amount": "1000000", "client_id": 1, "rail": "USDT/ethereum", "source": ADDRESSES["deposit A usdt"]}, at(1815), usdt_house),
        "a top_up_requested": mk("top_up_requested", {"amount": "1000", "client_id": 2, "destination": ADDRESSES["deposit A usdt"], "rail": "ETH/ethereum", "sweep": 1}, at(1815), eth_house),
        "an attempt_execution_failed": mk("attempt_execution_failed", {"attempt": 1, "block": block("eth 9", 26403900), "gas": gas(60000, 40 * GWEI), "id": Seq("usdt request"), "network_fee": "2400000000000000", "occurrence": 2, "txid": "ab" * 32}, at(1815), SEAT_A),
        "an attempt kind naming a house": mk("withdrawal_broadcast", {"attempt": 1, "id": Seq("usdt request"), "reason": None, "result": "broadcast"}, at(1815), usdt_house),
    }
    for what, record in later.items():
        specs = stage_form("S2")
        specs.append(record)
        fails, named = stage_outcome(mainnet_doc(specs), "S2")
        if not any(jl.ZR["stage"] in n for n in named):
            found.append(f"stage S2 takes {what}, or refuses it by other checks only: {named[:3]}")
        else:
            CONFIRMED["stage"] += 1
    txid = json.loads(next(i["line"] for i in mainnet_doc(stage_form("S2"))["journals"][0]["lines"] if '"fence":3' in i["line"] and '"withdrawal_prepared"' in i["line"]))["body"]["txid"]
    gas_forms = {
        "a paid-twice record with gas": (mk("withdrawal_paid_twice", {"amount": "10000000", "attempt": 1, "block": block("eth 10", 26403950), "gas": gas(60000, 40 * GWEI), "id": Seq("usdt request"), "network_fee": "2400000000000000", "occurrence": 2, "txid": txid}, at(1815), SEAT_A), "withdrawal_paid_twice has exactly its fields"),
        "a failure proof whose spender carries gas": (mk("withdrawal_failed", {"id": Seq("usdt request"), "network_fee": "2400000000000000", "occurrence": 1, "proof": [{"attempt": 1, "spenders": [{"block": block("eth 11", 26403960), "gas": gas(60000, 40 * GWEI), "txid": txid}]}]}, at(1815), SEAT_A), "withdrawal_failed.proof has its type and grammar"),
    }
    for what, (record, name) in gas_forms.items():
        specs = stage_form("S2")
        specs.append(record)
        fails, named = stage_outcome(mainnet_doc(specs), "S2")
        if not any(name in n for n in named):
            found.append(f"stage S2 takes {what}, or refuses it by other checks only: {named[:3]}")
        else:
            CONFIRMED["stage"] += 1
    return found


def deposit_day_stage_problems():
    jl = modules()[0]
    five = mainnet_specs()[:2]
    four = copy.deepcopy(five)
    four[0]["body"]["limits"] = copy.deepcopy(PILOT_LIMITS)
    forms = {"four": four, "five": five}
    found, saved = [], jl.DEPOSIT_DAY_MAINNET_LATER
    try:
        for later in (True, False):
            jl.DEPOSIT_DAY_MAINNET_LATER = later
            for form, specs in forms.items():
                fails, named = stage_outcome(mainnet_doc(specs), jl.MAINNET_FILE_STAGE)
                if (form == "four") == later:
                    if fails:
                        found.append(f"with DEPOSIT_DAY_MAINNET_LATER {later} a mainnet launch with the {form}-key limits is refused: {named[:3]}")
                    else:
                        CONFIRMED["stage"] += 1
                    continue
                wanted = ZS_NAMES["four"] if form == "five" else ZS_NAMES["five"]
                if not any(wanted in n for n in named):
                    found.append(f"with DEPOSIT_DAY_MAINNET_LATER {later} a mainnet launch with the {form}-key limits is taken, or refused by other checks only: {named[:3]}")
                else:
                    CONFIRMED["stage"] += 1
    finally:
        jl.DEPOSIT_DAY_MAINNET_LATER = saved
    return found


def main():
    staged = stage_problems() + deposit_day_stage_problems()
    for failure in staged:
        print(f"FAIL staged mainnet form: {failure}")
    if staged:
        sys.exit(f"{len(staged)} staged mainnet form judgements failed")
    doc = json.loads(LINES_FORMAT_2.read_text())
    upgrade = doc["journals"][0]["lines"]
    custody_kinds = []
    for item in upgrade:
        r = json.loads(item["line"])
        if r["fmt"] == 2 and r["kind"] not in custody_kinds and r["kind"] not in (
            "format_upgrade", "balance", "account_opened", "faucet_credit", "order_accepted", "order_rejected", "seal", "seal_skipped", "outcome",
        ):
            custody_kinds.append(r["kind"])
    plants = {}
    for kind in custody_kinds:
        fields = sorted(json.loads(upgrade[first(upgrade, kind)]["line"])["body"])
        plants[f"{kind} without {fields[0]}"] = (0, kind, deleter(["body", fields[0]]), "has exactly its fields")
        plants[f"{kind} with an extra field"] = (0, kind, setter(["body", "extra"], 1), "has exactly its fields")
        for field in fields:
            plants[f"{kind} with {field} of the wrong type"] = (0, kind, setter(["body", field], [[]]), f"{kind}.{field} has its type and grammar")
    foreign = json.loads(upgrade[first(upgrade, "foreign_received")]["line"])["body"]["identity"]
    big = 2**53
    G = "has its type and grammar"
    plants.update({
        "a rail outside the journal's rails": (0, "deposit_address", body(rail="BTC/bitcoin-testnet4"), "is one of the generation's rails"),
        "an address of 19 characters": (0, "deposit_address", body(address="a" * 19), "deposit_address.address " + G),
        "an address of 129 characters": (0, "deposit_address", body(address="a" * 129), "deposit_address.address " + G),
        "an address with -": (0, "deposit_address", body(address="bcrt1q-deposit-address-xxxxxxx"), "deposit_address.address " + G),
        "a tx of odd length": (0, "withdrawal_prepared", body(tx="020"), "withdrawal_prepared.tx " + G),
        "a tx over 2^20 hex": (0, "withdrawal_prepared", body(tx="ab" * (2**19 + 1)), "withdrawal_prepared.tx " + G),
        "a block height of -1": (0, "deposit_credited", setter(["body", "block", "height"], -1), "deposit_credited.block " + G),
        "a block height of 2^53": (0, "deposit_credited", setter(["body", "block", "height"], big), "deposit_credited.block " + G),
        "an occurrence of 0": (0, "deposit_credited", body(occurrence=0), "deposit_credited.occurrence " + G),
        "an occurrence of 2^53": (0, "deposit_credited", body(occurrence=big), "deposit_credited.occurrence " + G),
        "an attempt of 0": (0, "withdrawal_sent", body(attempt=0), "withdrawal_sent.attempt " + G),
        "an attempt of 2^53": (0, "withdrawal_sent", body(attempt=big), "withdrawal_sent.attempt " + G),
        "an id of 0": (0, "withdrawal_cancelled", body(id=0), "withdrawal_cancelled.id " + G),
        "an id of 2^53": (0, "withdrawal_cancelled", body(id=big), "withdrawal_cancelled.id " + G),
        "a client_id of 2^53": (0, "withdrawal_requested", body(client_id=big), "withdrawal_requested.client_id " + G),
        "an unknown attempt kind": (0, "withdrawal_prepared", body(kind="replace"), "withdrawal_prepared.kind " + G),
        "an unknown broadcast result": (0, "withdrawal_broadcast", body(result="sent"), "withdrawal_broadcast.result " + G),
        "an unknown suspense reason": (0, "deposit_suspense", body(reason="late"), "deposit_suspense.reason " + G),
        "an unknown feed": (0, "custody_cursor", body(feed="withdrawals"), "custody_cursor.feed " + G),
        "a reason text with broadcast": (0, "withdrawal_broadcast", body(reason="ok"), "a broadcast reason is text only with refused"),
        "an identity with k -1": (0, "deposit_credited", setter(["body", "identity", "k"], -1), "deposit_credited.identity " + G),
        "a credit above its asset's ceiling": (0, "deposit_credited", setter(["body", "identity", "amount"], str(21_000_000 * 10**8 + 1)), "quarantined"),
        "an over_ceiling quarantine at its ceiling": (0, "deposit_quarantined", setter(["body", "identity", "amount"], str(21_000_000 * 10**8)), "reason holds"),
        "a credit of our asset past 2^126": (0, "deposit_credited", setter(["body", "identity", "amount"], str(2**126 + 1)), "an amount of our asset is at most 2^126"),
        "an identity with a 63-hex txid": (0, "deposit_credited", setter(["body", "identity", "txid"], "a" * 63), "deposit_credited.identity " + G),
        "an identity whose network is not its rail's": (0, "deposit_credited", setter(["body", "identity", "network"], "bitcoin-testnet4"), "identity's network is its rail's"),
        "a launch with one operator key": (1, "launch", lambda r: r["body"].update(operators=r["body"]["operators"][:1]), "two operator keys, 64 hex, sorted, distinct"),
        "a launch with three operator keys": (1, "launch", lambda r: r["body"].update(operators=r["body"]["operators"] + ["c" * 64]), "two operator keys, 64 hex, sorted, distinct"),
        "a launch with two equal operator keys": (1, "launch", lambda r: r["body"].update(operators=[r["body"]["operators"][0]] * 2), "two operator keys, 64 hex, sorted, distinct"),
        "a launch with unsorted operator keys": (1, "launch", lambda r: r["body"].update(operators=r["body"]["operators"][::-1]), "two operator keys, 64 hex, sorted, distinct"),
        "a format_upgrade naming an operator key that is no canonical point": (0, "format_upgrade", lambda r: r["body"].update(operators=[r["body"]["operators"][0], "ee" + "ff" * 30 + "7f"]), "an Ed25519 point's canonical encoding"),
        "a format-2 launch naming an operator key that is no point": (1, "launch", lambda r: r["body"].update(operators=["01" * 32, "02" * 32]), "an Ed25519 point's canonical encoding"),
        "an operator key of 63 hex": (0, "format_upgrade", lambda r: r["body"].update(operators=[r["body"]["operators"][0][:63], r["body"]["operators"][1]]), "two operator keys, 64 hex, sorted, distinct"),
        "house_adjusted with one operator": (0, "house_adjusted", lambda r: r["body"].update(operators=r["body"]["operators"][:1]), "house_adjusted.operators " + G),
        "house_adjusted with three operators": (0, "house_adjusted", lambda r: r["body"].update(operators=(r["body"]["operators"] * 2)[:3]), "house_adjusted.operators " + G),
        "house_adjusted with two equal operators": (0, "house_adjusted", lambda r: r["body"].update(operators=[r["body"]["operators"][0]] * 2), "house_adjusted.operators " + G),
        "house_adjusted with unsorted operators": (0, "house_adjusted", lambda r: r["body"].update(operators=r["body"]["operators"][::-1]), "house_adjusted.operators " + G),
        "house_adjusted with a wrong signature": (0, "house_adjusted", lambda r: r["body"]["operators"][0].update(signature=("0" if r["body"]["operators"][0]["signature"][0] != "0" else "1") + r["body"]["operators"][0]["signature"][1:]), "signature verifies"),
        "house_adjusted whose evidence was changed after signing": (0, "house_adjusted", body(evidence="changed after signing"), "signature verifies"),
        "house_adjusted signed by a key not the generation's": (0, "house_adjusted", lambda r: r["body"]["operators"][1].update(operator="e" * 64), "both of the generation's operator keys sign"),
        "house_adjusted gain with a negative amount": (0, "house_adjusted", body(amount="-5"), "loss is negative, gain positive"),
        "house_adjusted seed in a journal with rails": (0, "house_adjusted", body(reason="seed"), "loss is negative, gain positive"),
        "a reused house_adjusted nonce": (0, "house_adjusted", lambda r: None, "nonce is never seen twice", 1, lambda doc: reuse_nonce(doc)),
        "a proof out of attempt order": (0, "withdrawal_failed", lambda r: r["body"].update(proof=[dict(r["body"]["proof"][0], attempt=2), r["body"]["proof"][0]]), "withdrawal_failed.proof " + G),
        "a proof with empty spenders": (0, "withdrawal_failed", lambda r: r["body"]["proof"][0].update(spenders=[]), "withdrawal_failed.proof " + G),
        "a signed decimal -0": (0, "balance", body(available="-0"), "available is a signed decimal string"),
        "a signed decimal +1": (0, "balance", body(available="+1"), "available is a signed decimal string"),
        "a signed decimal -01": (0, "balance", body(available="-01"), "available is a signed decimal string"),
        "a reconciliation whose out entries are out of order": (0, "reconciliation", lambda r: r["body"].update(final_unjournaled_out=r["body"]["final_unjournaled_out"][::-1]), "reconciliation.final_unjournaled_out " + G),
        "a format-2 order_accepted on a ledger id": (0, "order_accepted", setter(["account"], "ff010000000000000000000000425443"), "names a ledger id only in a ledger's own kinds and balances"),
        "a format-2 account_opened starting ff": (0, "account_opened", setter(["account"], CARRIED), "an account opened under format 2 never starts with ff"),
        "a reconciliation whose heights are out of order": (0, "reconciliation", lambda r: r["body"].update(heights=[dict(r["body"]["heights"][0], rail="BTC/bitcoin-testnet4"), r["body"]["heights"][0]]), "reconciliation.heights " + G),
        "a reconciliation naming a rail twice in heights": (0, "reconciliation", lambda r: r["body"].update(heights=r["body"]["heights"] * 2), "reconciliation.heights " + G),
        "a reconciliation naming a foreign transfer twice": (0, "reconciliation", lambda r: r["body"].update(foreign=[foreign, foreign]), "reconciliation.foreign " + G),
        "a reconciliation whose equation is off by 1": (0, "reconciliation", body(difference="1"), "holdings + out - in - owed = difference"),
        "a reconciliation whose owed is -0": (0, "reconciliation", body(owed="-0"), "reconciliation.owed " + G),
        "a reconciliation with an in entry of 2^126 + 1": (0, "reconciliation", lambda r: in_past_2_126(r, foreign), "every final_unjournaled_in amount is at most 2^126"),
        "a reconciliation whose owed is not the sum at its cut": (0, "reconciliation", lambda r: r["body"].update(owed=str(int(r["body"]["owed"]) + 1), holdings=str(int(r["body"]["holdings"]) + 1)), "owed is U + S + H + F"),
        "a reconciliation whose cut is not before it": (0, "reconciliation", lambda r: r["body"]["cut"].update(seq=r["seq"]), "the cut is at or after"),
        "a reconciliation with a cancel entry that is not its network fee": (0, "reconciliation", lambda r: r["body"].update(final_unjournaled_out=[r["body"]["final_unjournaled_out"][0], dict(r["body"]["final_unjournaled_out"][1], amount="1501")], holdings=str(int(r["body"]["holdings"]) - 1)), "a cancel's is its network fee"),
        "a user balance naming ETH": (0, "balance", lambda r: r["body"].update(asset="ETH"), "a user balance names a user asset", 6),
        "a BTC reserve of 12,345 satoshis": (0, "balance", body(reserved="12345", book=None), "a BTC reserve is whole lots", 6),
        "a ledger balance with something held": (0, "balance", body(held="1"), "a ledger balance has no book, nothing held or reserved"),
        "a balance off its cause's move by 1 satoshi": (0, "balance", body(available="10050001"), "the balance is the one before plus its cause's move", 6),
        "a custody balance block naming a book": (0, "balance", body(book="BTC-USDT"), "a custody record's balance block names no book", 6),
        "a suspense balance off its cause's move": (0, "balance", body(available="-1"), "the balance is the one before plus its cause's move", 8),
        "a segment key of 19 digits": (0, "segment_confirmed", lambda r: r["body"].update(segment=r["body"]["segment"][:-1]), "segment_confirmed.segment " + G),
        "a segment key of 21 digits": (0, "segment_confirmed", lambda r: r["body"].update(segment=r["body"]["segment"] + "0"), "segment_confirmed.segment " + G),
        "a segment key in upper case": (0, "segment_confirmed", lambda r: r["body"].update(segment=r["body"]["segment"].upper()), "segment_confirmed.segment " + G),
        "a segment_confirmed whose last lacks gen": (0, "segment_confirmed", lambda r: r["body"]["last"].pop("gen"), "segment_confirmed.last " + G),
        "a segment_confirmed with clock_error_ns -1": (0, "segment_confirmed", body(clock_error_ns=-1), "segment_confirmed.clock_error_ns " + G),
        "a segment_confirmed with clock_error_ns 2^53": (0, "segment_confirmed", body(clock_error_ns=big), "segment_confirmed.clock_error_ns " + G),
        "a segment_confirmed with an account": (0, "segment_confirmed", setter(["account"], "00000000000000000000000000000011"), "segment_confirmed's account is null"),
        "a segment_confirmed whose range holds no outcome": (0, "segment_confirmed", lambda r: r["body"]["last"].update(seq=r["body"]["last"]["seq"] - 1), "the range holds an outcome"),
        "a segment_confirmed whose range reaches itself": (0, "segment_confirmed", lambda r: r["body"]["last"].update(seq=r["seq"]), "the range runs from the key's first record to last"),
        "a format-1 record in a format-2 generation": (0, "deposit_address", setter(["fmt"], 1), "the record's fmt is its generation's first record's"),
        "a format-2 record in a format-1 generation": (0, "book_listed", setter(["fmt"], 2), "the record's fmt is its generation's first record's"),
        "a record of format 3": (0, "deposit_address", setter(["fmt"], 3), "record format 1 or 2"),
        "an upgrade whose USDT baseline is not U + F at its parent": (0, "format_upgrade", lambda r: r["body"]["baseline"].update(USDT="1"), "baseline is U + F of each asset at its parent"),
        "an upgrade whose USDT fees is not its parent's fee account": (0, "format_upgrade", lambda r: r["body"]["fees"].update(USDT="1"), "fees is F of each asset at its parent"),
        "an upgrade with a BTC fee": (0, "format_upgrade", lambda r: r["body"]["fees"].update(BTC="1"), "baseline and fees hold the four assets"),
        "an upgrade with ETH in its baseline": (0, "format_upgrade", lambda r: r["body"]["baseline"].update(ETH="1"), "baseline and fees hold the four assets"),
        "an upgrade whose baseline lacks BTC": (0, "format_upgrade", lambda r: r["body"]["baseline"].pop("BTC"), "baseline and fees hold the four assets"),
        "an upgrade whose baseline has a leading zero": (0, "format_upgrade", lambda r: r["body"]["baseline"].update(USDT="00"), "baseline and fees hold the four assets"),
        "a format_upgrade from format 2": (0, "format_upgrade", body(from_format=2), "from_format is its parent's format"),
        "a format_upgrade from format 0": (0, "format_upgrade", body(from_format=0), "from_format is its parent's format"),
        "a format_upgrade from format true": (0, "format_upgrade", body(from_format=True), "are integers"),
        "a format_upgrade with an account": (0, "format_upgrade", setter(["account"], "00000000000000000000000000000011"), "format_upgrade's account is null"),
        "a format_upgrade whose parent is not the tail": (0, "format_upgrade", body(parent_seq=1), "chains from the tail of its parent"),
        "a format_upgrade with format 1's assets": (0, "format_upgrade", body(assets=[{"asset": "BTC", "scale": 8}, {"asset": "USDT", "scale": 6}]), "lists format 2's four assets"),
        "a format_upgrade with rule version 1": (0, "format_upgrade", body(rule_version=1), "lists format 2's four assets and rule version 2"),
        "a format_upgrade with rule version 3": (0, "format_upgrade", body(rule_version=3), "lists format 2's four assets and rule version 2"),
        "a format_upgrade with a rail outside format 2's list": (0, "format_upgrade", lambda r: r["body"]["rails"][0].update(rail="BTC/bitcoin-mainnet"), "rails are format 2's"),
        "a gas rail naming the USDT rail's token": (0, "format_upgrade", lambda r: r["body"]["rails"][1].update(token=r["body"]["rails"][2]["token"]), "names a token"),
        "a deposit_credited whose token is not its rail's": (0, "deposit_credited", setter(["body", "identity", "token"], "0x5FbDB2315678afecb367f032d93F642f64180aa3"), "token is its rail's token"),
        "a foreign entry whose token a rail on the network has": (0, "foreign_received", setter(["body", "identity", "token"], "0x5FbDB2315678afecb367f032d93F642f64180aa3"), "token is none of the network's rails'"),
        "a house_funded whose asset is not its rail's": (0, "house_funded", body(asset="USDT"), "account is the house of its asset"),
        "a deposit address on a gas asset's rail": (0, "deposit_address", body(rail="ETH/ethereum-anvil"), "on a user asset's rail"),
        "an account_opened with a ledger id": (0, "account_opened", setter(["account"], "ff010000000000000000000000425443"), "never starts with ff"),
        "a withdrawal fee other than 0": (0, "withdrawal_requested", body(fee="1"), "withdrawal_requested.fee " + G),
        "an expiry that is not a time": (0, "withdrawal_prepared", body(expiry="tomorrow"), "withdrawal_prepared.expiry " + G),
        "a second withdrawal with a client_id the account used": (0, "withdrawal_requested", body(client_id=1), "withdrawal_requested key is once", 1),
        "a credit to an address bound to another account": (0, "deposit_credited", setter(["account"], "00000000000000000000000000000022"), "bound to its account on its rail"),
        "a credit below its rail's minimum": (0, "deposit_credited", setter(["body", "identity", "amount"], "9999"), "at least its rail's minimum"),
        "a removal of an occurrence never journaled": (0, "deposit_removed", body(occurrence=2), "names the identity's live disposition"),
        "a disposition whose occurrence skips one": (0, "deposit_credited", body(occurrence=2), "one past the identity's last"),
        "withdrawal_sent naming a record that is no withdrawal": (0, "withdrawal_sent", body(id=3), "names a withdrawal of its account by its id"),
        "withdrawal_sent naming an attempt already sent": (0, "withdrawal_sent", body(attempt=1), "naming the newest prepared attempt not yet sent", 1),
        "a bump prepared from requested": (0, "withdrawal_prepared", body(kind="bump"), "withdrawal_prepared from requested"),
        "an attempt prepared out of order": (0, "withdrawal_prepared", body(attempt=3), "one past the withdrawal's last prepared attempt", 1),
        "a completion whose network fee is not its attempt's": (0, "withdrawal_completed", body(network_fee="1411"), "network_fee is its attempt's prepared network_fee"),
        "a failure whose network fee is not its spenders'": (0, "withdrawal_failed", body(network_fee="1000"), "the prepared network_fee of our attempts among its spenders"),
        "a reopening whose completion is not live": (0, "withdrawal_reopened", body(occurrence=2), "naming its live completion"),
        "a reopening's synthesized completion with the wrong occurrence": (0, "withdrawal_completed", body(occurrence=3), "a reopening of a withdrawal with a live paid-twice record writes", 1),
        "a paid-twice whose amount is not its withdrawal's": (0, "withdrawal_paid_twice", body(amount="29999"), "a paid-twice amount is its withdrawal's"),
        "a cancel naming a record that is no withdrawal": (0, "withdrawal_cancelled", body(id=1), "names a withdrawal of its account by its id"),
        "a cancel of another account's withdrawal": (0, "withdrawal_cancelled", setter(["account"], "00000000000000000000000000000022"), "names a withdrawal of its account by its id"),
        "a second withdrawal_cancelled of the id": (0, "withdrawal_cancelled", None, "withdrawal_cancelled key is once", 0, cancelled_twice),
        "a frozen rejection of an account with no debt": (0, "order_rejected", setter(["account"], "00000000000000000000000000000011"), "frozen names an account with debt"),
        "a broadcast before its attempt is prepared": (0, "withdrawal_broadcast", body(attempt=5), "a broadcast follows its attempt's withdrawal_prepared"),
        "a 101-lot order accepted after the seal moved the lowered limits in": (0, "order_rejected", as_acceptance, "within the market limits in force", 1),
        "a 101-lot too_large before the seal": (0, "order_accepted", as_rejection("too_large"), "names the first of section 9's checks that fails", 1),
        "a 101-lot too_large after the seal_skipped, before the seal": (0, "order_accepted", as_rejection("too_large"), "names the first of section 9's checks that fails", 2),
        "a price_range within the range": (0, "order_rejected", body(price=10200000), "names the first of section 9's checks that fails", 2),
        "a value_too_large within the value": (0, "order_rejected", body(lots=1), "names the first of section 9's checks that fails", 3),
        "a value_too_large at an out-of-range price": (0, "order_rejected", body(price=11000001), "names the first of section 9's checks that fails", 3),
        "a frozen account's out-of-range rejection named price_range": (0, "order_rejected", body(reason="price_range"), "names the first of section 9's checks that fails", 4),
        "a version-2 batch's seal carrying 1": (0, "seal", body(rule_version=1), "a seal names the version of the batch it seals", 1),
        "the first seal after the upgrade carrying 2": (0, "seal", body(rule_version=2), "a seal names the version of the batch it seals", 0),
        "a format-2 launch with rule version 1": (1, "launch", body(rule_version=1), "rule version 2 (section 9)"),
        "a format-2 launch with rule version 3": (1, "launch", body(rule_version=3), "rule version 2 (section 9)"),
        "a format-2 launch's listing with rule version 1": (1, "book_listed", body(rule_version=1), "the listing has exactly"),
        "a format-2 launch without markets": (1, "launch", deleter(["body", "markets"]), "a format-2 launch has assets, limits, markets"),
        "a format_upgrade without markets": (0, "format_upgrade", deleter(["body", "markets"]), "format_upgrade has exactly its fields"),
        "a format_upgrade whose markets has max_lots 0": (0, "format_upgrade", market(max_lots=0), "a markets map follows section 9"),
        "a format-2 launch whose markets has max_open 201": (1, "launch", market(max_open=201), "a markets map follows section 9"),
        "a limits_changed whose markets has max_lots 0": (0, "limits_changed", market(max_lots=0), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has max_lots 10,000,001": (0, "limits_changed", market(max_lots=10_000_001), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has max_open 0": (0, "limits_changed", market(max_open=0), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has max_open 201": (0, "limits_changed", market(max_open=201), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has min_price 0": (0, "limits_changed", market(min_price=0), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has min_price above max_price": (0, "limits_changed", market(min_price=11_000_001), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has max_price 10,000,000,001": (0, "limits_changed", market(max_price=10_000_000_001), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has max_value 0": (0, "limits_changed", market(max_value="0"), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has max_value 01": (0, "limits_changed", market(max_value="01"), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has max_value 10^14 + 1": (0, "limits_changed", market(max_value="100000000000001"), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has an integer max_value": (0, "limits_changed", market(max_value=500000000), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has an entry without max_open": (0, "limits_changed", lambda r: r["body"]["markets"]["BTC-USDT"].pop("max_open"), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has an entry with a sixth key": (0, "limits_changed", market(min_lots=1), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has a second book": (0, "limits_changed", lambda r: r["body"]["markets"].update({"ETH-USDT": r["body"]["markets"]["BTC-USDT"]}), "limits_changed.markets has its type and grammar", 1),
        "a limits_changed whose markets has no BTC-USDT": (0, "limits_changed", lambda r: r["body"].update(markets={"ETH-USDT": r["body"]["markets"]["BTC-USDT"]}), "limits_changed.markets has its type and grammar", 1),
    })
    plants.update({
        "key with unknown permission": (0, "key_created", body(permissions=["admin", "read"]), "key_created.permissions has its type and grammar"),
        "key with unsorted permissions": (0, "key_created", body(permissions=["trade", "read"]), "key_created.permissions has its type and grammar"),
        "withdraw without a range at creation": (0, "key_created", body(permissions=["read", "withdraw"]), "withdraw permission requires an IP range"),
        "withdraw without a range at scope change": (0, "key_scopes_changed", body(ip_ranges=[]), "withdraw permission requires an IP range"),
        "noncanonical IP range": (0, "key_scopes_changed", body(ip_ranges=["192.0.2.1/24"]), "key_scopes_changed.ip_ranges has its type and grammar"),
        "unknown key": (0, "key_scopes_changed", body(key_id="77" * 16), "a key change names an existing key owned by the account"),
        "wrong key owner": (0, "key_revoked", setter(["account"], "77" * 16), "a key change names an existing key owned by the account"),
    })
    fmt1 = json.loads(LINES.read_text())
    rejected = [i for i, item in enumerate(fmt1) if json.loads(item["line"])["kind"] == "order_rejected"][0]
    problems = snapshot_pilot_problems() + rehearsal_snapshot_problems() + house_snapshot_problems() + switch_problems()
    for problem in problems:
        print(f"FAIL {problem}")
    fails = len(problems)
    for problem in ed25519_problems() + carried_account_problems() + amount_bound_problems() + gross_flow_problems() + codec_problems() + network_part_problems() + faucet_assets_problems() + bitcoin_shape_row_problems():
        fails += 1
        print(f"FAIL {problem}")
    with tempfile.TemporaryDirectory() as tmp:
        good = subprocess.run([sys.executable, "-I", str(CHECK), str(LINES), str(LINES_FORMAT_2)], capture_output=True, text=True)
        if good.returncode != 0:
            fails += 1
            print(f"FAIL the published vectors are refused: {good.stdout[-2000:]}")
        same = oracle([str(LINES), str(LINES_FORMAT_2)])
        if (same.returncode, sorted(same.stdout.splitlines())) != (good.returncode, sorted(good.stdout.splitlines())):
            fails += 1
            print("FAIL the in-process oracle the plants use does not print the lines the oracle's own process prints for the published vectors")
        frozen = copy.deepcopy(fmt1)
        record = json.loads(frozen[rejected]["line"])
        record["body"]["reason"] = "frozen"
        frozen[rejected] = {"line": canonical(record), "hash": ""}
        path_1 = Path(tmp) / "fmt1.json"
        path_1.write_text(json.dumps(rechain(frozen, rejected)))
        outcome = refused(path_1, LINES_FORMAT_2, "the reject name frozen exists only in format 2")
        if outcome:
            fails += 1
            print(f"FAIL a frozen rejection in a format-1 journal: {outcome}")
        for kind in ("key_created", "key_scopes_changed", "key_revoked"):
            named = copy.deepcopy(fmt1)
            source = json.loads(upgrade[first(upgrade, kind)]["line"])
            last = json.loads(named[-1]["line"])
            source.update(fmt=1, gen=last["gen"], seq=last["seq"] + 1)
            named.append({"line": canonical(source), "hash": ""})
            path_1.write_text(json.dumps(rechain(named, len(named) - 1)))
            outcome = refused(path_1, LINES_FORMAT_2, f"{kind} exists only in format 2")
            if outcome:
                fails += 1
                print(f"FAIL {kind} in format 1: {outcome}")
        for reason in ("price_range", "value_too_large"):
            named = copy.deepcopy(fmt1)
            record = json.loads(named[rejected]["line"])
            record["body"]["reason"] = reason
            named[rejected] = {"line": canonical(record), "hash": ""}
            path_1.write_text(json.dumps(rechain(named, rejected)))
            outcome = refused(path_1, LINES_FORMAT_2, "exist only in a version-2 batch")
            if outcome:
                fails += 1
                print(f"FAIL a {reason} rejection in a format-1 journal: {outcome}")
        path = Path(tmp) / "fee-ledger-id.json"
        path.write_text(json.dumps(with_format_1_money(doc, "ff030000000000000000000055534454")))
        outcome = refused_only(LINES, path, "while a format-1 account holds one of the twelve ledger ids")
        if outcome:
            fails += 1
            print(f"FAIL an upgrade while a format-1 account holding money has the USDT fee ledger's id: {outcome}")
        path = Path(tmp) / "skip.json"
        path.write_text(json.dumps(skipping(doc)))
        outcome = refused(LINES, path, "the oldest unconfirmed outcome of a format-2 generation is in this segment")
        if outcome:
            fails += 1
            print(f"FAIL a segment_confirmed that skips an older unconfirmed outcome: {outcome}")
        for what, build in {
            "a credit that pays only part of a debt": partial_repayment,
            "a house a booked loss takes below zero, then an unrelated cursor": house_below_zero_then_cursor,
            "an ETH reconciliation whose owed is below zero, after a loss took ETH's house below zero": negative_eth_owed,
            "a deposit orphaned by a recovery and journaled again after it": recovery_restores_the_replay,
            "a journal whose format-1 faucet money carries into format 2 (B in the equation)": with_format_1_money,
            "a reconciliation whose cut is in the format-1 generation, on the active chain": cut_in_format_1,
            "a reconciliation whose cut is the format-1 launch": cut_at_format_1_launch,
            "a reconciliation whose cut is a format-1 snapshot record": lambda doc: with_format_1_snapshot(doc, 3),
            "a quarantined transfer claiming 2^200": quarantine_claiming_2_200,
            "ETH past its ceiling sent to a USDT deposit address, quarantined under ETH": wrong_asset_quarantined,
            "a USDT transfer above the lowered ceiling, quarantined over_ceiling": after_the_change(usdt_quarantine(LOWERED_USDT + 1, "over_ceiling")),
            "a USDT gain at the lowered ceiling": after_the_change(usdt_gain(LOWERED_USDT, lambda doc: "6a" * 16)),
            "a limits_changed raising USDT's ceiling to its hard maximum": after_the_change(lambda doc: [{"account": None, "body": signed_as(doc, b"fbx-limits-changed-v1", {"limits": certification(doc), "nonce": "6b" * 16}), "kind": "limits_changed"}]),
            "a limits_changed whose USDT ceiling and day equal the rail's minimum": resigned_change(limits=usdt_ceiling(1_000_000, 1_000_000)),
            "a format-2 launch whose markets sit at each lower bound": launch_markets({"BTC-USDT": {"max_lots": 1, "max_open": 1, "max_price": 10_000_000_000, "max_value": "1", "min_price": 10_000_000_000}}),
            "a format-2 launch whose markets sit at each upper bound": launch_markets({"BTC-USDT": {"max_lots": 10_000_000, "max_open": 200, "max_price": 10_000_000_000, "max_value": "100000000000000", "min_price": 1}}),
            "a recovery after a limits_changed, then a transfer above the changed ceiling quarantined": recovered_after_a_change(LOWERED_USDT + 1),
            "a BTC withdrawal of exactly the account's available, under a raised day": after_the_change(btc_day_then_request(2 * 10**7, 8_055_000)),
            "a BTC withdrawal that brings the day's sum exactly to a lowered day": after_the_change(btc_day_then_request(75_000, 10_000)),
            "a BTC credit that brings N exactly to the net": after_the_change(btc_caps_then({"net": "100000"}, btc_credit(10_000))),
            "a BTC transfer past the net, held over_limit": after_the_change(btc_caps_then({"net": "90000"}, btc_over_limit(10_000))),
            "an over_limit entry credited out once a raise makes room": after_the_change(btc_caps_then({"net": "90000"}, btc_over_limit(10_000, credit_out=True, raise_to="100000"))),
            "a BTC withdrawal that brings the exchange's day exactly to exchange_day": after_the_change(btc_caps_then({"exchange_day": "75000"}, btc_request(10_000))),
            "a second failure, which moves no N, then a transfer past the net held over_limit": after_the_change(btc_caps_then({"net": "99999"}, lambda doc: failed_again(doc) + btc_over_limit(10_000)(doc))),
        }.items():
            path = Path(tmp) / "taken.json"
            path.write_text(json.dumps(build(doc)))
            r = oracle([str(LINES), str(path)])
            if r.returncode != 0:
                fails += 1
                named = [line for line in r.stdout.splitlines() if line.startswith("FAIL")][:3] or r.stderr.strip().splitlines()[-1:]
                print(f"FAIL {what} is refused: {named}")
            else:
                CONFIRMED["taken"] += 1
        for what, (build, fragment) in {
            "a house loss that takes the gross flow past 2^125": (loss_past_the_gross_flow_cap, "gross flow within 2^125"),
            "a reconciliation whose cut is before the last reconciliation record": (reconciliation_cut_before_the_last, "the cut is at or after the asset's last reconciliation"),
            "a fee-ledger balance in a faucet credit's block": (fee_ledger_after("faucet_credit"), "a fee-ledger balance is in an outcome's block"),
            "a fee-ledger balance in an outcome's block with a hold": (fee_ledger_after("outcome", held="1"), "a fee-ledger balance is USDT"),
            "a modify refused frozen for an account with no debt": (reconciliation_cut_before_the_last, "frozen names an account with debt"),
            "a reconciliation whose cut is before a format-1 snapshot": (lambda doc: with_format_1_snapshot(doc, 2), "the cut is at or after"),
            "a recovery whose parent an earlier recovery orphaned": (recovery_to_an_orphaned_parent, "a recovery's parent is on the active chain"),
            "a limits_changed signed over fbx-house-adjusted-v1": (resigned_change(tag=b"fbx-house-adjusted-v1"), "each limits_changed signature verifies"),
            "a limits_changed equal to the limits in force": (resigned_change(limits=certification), "a limits_changed differs from the limits in force"),
            "a limits_changed whose USDT ceiling is below the rail's minimum": (resigned_change(limits=usdt_ceiling(999_999, 0)), "a limits map follows section 2"),
            "a limits_changed equal to the effective next markets while they are pending": (new_limits_change(latest_markets), "a limits_changed differs from the limits in force or the effective next markets"),
            "a limits_changed carrying the markets in force, which clears next, then a too_large after the seal": (new_limits_change(in_force_markets), "names the first of section 9's checks that fails"),
            "a limits_changed whose USDT ceiling is above its hard maximum": (resigned_change(limits=usdt_ceiling(10**18 + 1, 0)), "a limits map follows section 2"),
            "a limits_changed whose USDT day is above its ceiling": (resigned_change(limits=usdt_ceiling(10**12, 10**12 + 1)), "a limits map follows section 2"),
            "a limits_changed whose BTC day is null": (resigned_change(limits=asset_limits("BTC", 10**8, None)), "a limits map follows section 2"),
            "a limits_changed with a day for ETH": (resigned_change(limits=asset_limits("ETH", 10**18, 1)), "a limits map follows section 2"),
            "a limits_changed with a net for ETH": (resigned_change(limits=capped("ETH", "net")), "a limits map follows section 2"),
            "a limits_changed with an exchange_day for TRX": (resigned_change(limits=capped("TRX", "exchange_day")), "a limits map follows section 2"),
            "a limits_changed reusing a house_adjusted nonce": (resigned_change(nonce=first_house_nonce), "a nonce neither signed kind used before"),
            "a house_adjusted reusing a limits_changed nonce": (after_the_change(usdt_gain(5, lambda doc: record_like(doc, "limits_changed")["body"]["nonce"])), "a nonce neither signed kind used before"),
            "a USDT gain above the lowered ceiling": (after_the_change(usdt_gain(LOWERED_USDT + 1, lambda doc: "6c" * 16)), "within its asset's ceiling in force"),
            "a USDT quarantine over_ceiling at the lowered ceiling": (after_the_change(usdt_quarantine(LOWERED_USDT, "over_ceiling")), "a quarantine's reason holds"),
            "a USDT quarantine over_flow above the lowered ceiling": (after_the_change(usdt_quarantine(LOWERED_USDT + 1, "over_flow")), "a quarantine's reason holds"),
            "a BTC withdrawal one satoshi above the account's available, under a raised day": (after_the_change(btc_day_then_request(2 * 10**7, 10_075_001)), "at most the account's available"),
            "a BTC withdrawal one satoshi past a lowered day": (after_the_change(btc_day_then_request(74_999, 10_000)), "day in force"),
            "a BTC credit one satoshi past the net": (after_the_change(btc_caps_then({"net": "99999"}, btc_credit(10_000))), "within its net"),
            "an over_limit entry whose amount fits the net": (after_the_change(btc_caps_then({"net": "100000"}, btc_over_limit(10_000))), "over_limit"),
            "a suspense_credited past the net": (after_the_change(btc_caps_then({"net": "90000"}, btc_over_limit(10_000, credit_out=True))), "within its net"),
            "a BTC withdrawal one satoshi past exchange_day": (after_the_change(btc_caps_then({"exchange_day": "74999"}, btc_request(10_000))), "exchange_day"),
            "an ETH quarantine on the ETH rail to a USDT deposit address, which the USDT rail reports": (after_the_change(eth_quarantined_on_its_own_rail_to_a_usdt_address), "an address its rail takes"),
            "a BTC withdrawal on a UTC day before the newest request's": (after_the_change(btc_request(10_000, time="2026-11-04T23:59:59.000000Z")), "UTC day before"),
            "a recovery after a limits_changed, then a quarantine at the changed ceiling": (recovered_after_a_change(LOWERED_USDT), "a quarantine's reason holds"),
        }.items():
            path = Path(tmp) / "built.json"
            path.write_text(json.dumps(build(doc)))
            outcome = refused(LINES, path, fragment)
            if outcome:
                fails += 1
                print(f"FAIL {what}: {outcome}")
        for what, kind, changes, fragment in [
            ("reused creation operation", "key_created", {"key_id": "88" * 16, "permissions": ["read"]}, "a creation operation id is used once per account"),
            ("duplicate key", "key_created", {"operation_id": "88" * 16}, "a key id is created once"),
            ("scope change after revocation", "key_scopes_changed", {}, "a revoked key cannot change scopes"),
            ("second revocation", "key_revoked", {}, "a revoked key cannot change scopes"),
        ]:
            planted = copy.deepcopy(doc)
            lines = planted["journals"][0]["lines"]
            rec = json.loads(lines[first(lines, kind)]["line"])
            rec["body"].update(changes)
            rec["seq"] = json.loads(lines[-1]["line"])["seq"] + 1
            lines.append({"line": canonical(rec), "hash": ""})
            planted["journals"][0]["lines"] = rechain(lines, len(lines) - 1)
            path = Path(tmp) / "key-plant.json"
            path.write_text(json.dumps(planted))
            outcome = refused(LINES, path, fragment)
            if outcome:
                fails += 1
                print(f"FAIL {what}: {outcome}")
        for what, change in {
            "a read-only creation": body(permissions=["read"]),
            "a canonical IPv6 withdrawal range": body(ip_ranges=["2001:db8::/32"]),
        }.items():
            kind = "key_created" if what == "a read-only creation" else "key_scopes_changed"
            path = Path(tmp) / "key-good.json"
            path.write_text(json.dumps(plant(doc, 0, kind, change)))
            result = oracle([str(LINES), str(path)])
            if result.returncode:
                fails += 1
                print(f"FAIL {what}: {result.stdout[-1000:]}")
            else:
                CONFIRMED["taken"] += 1
        for what, spec in plants.items():
            journal, kind, change, fragment = spec[:4]
            nth = spec[4] if len(spec) > 4 else 0
            planted = spec[5](doc) if len(spec) > 5 else plant(doc, journal, kind, change, nth)
            path = Path(tmp) / "fmt2.json"
            path.write_text(json.dumps(planted))
            outcome = refused(LINES, path, fragment)
            if outcome:
                fails += 1
                print(f"FAIL {what}: {outcome}")
        if MAINNET.read_text() != render(mainnet_doc(mainnet_specs())):
            fails += 1
            print("FAIL the mainnet vectors are not the generator's output: run python3 -I check/journal_lines_selftest.py --write-mainnet")
        appended = copy.deepcopy(doc)
        tail = json.loads(appended["journals"][0]["lines"][-1]["line"])
        appended["journals"][0]["lines"].append({"line": canonical(dict(tail, kind="funding_stop", account=None, body={"on": True, "rail": "BTC/bitcoin-regtest"}, seq=tail["seq"] + 1)), "hash": ""})
        appended["journals"][0]["lines"] = rechain(appended["journals"][0]["lines"], len(appended["journals"][0]["lines"]) - 1)
        mainnet_rails = [{"minimum": "10000", "rail": "BTC/bitcoin", "token": None}, {"minimum": "0", "rail": "ETH/ethereum", "token": None}, {"minimum": "1000000", "rail": "USDT/ethereum", "token": TETHER}]
        upgraded = plant(doc, 0, "format_upgrade", lambda r: r["body"].update(rails=mainnet_rails))
        upgraded["journals"][0]["lines"] = upgraded["journals"][0]["lines"][:3]
        mainnet_upgrade_with_deposit_day = plant(doc, 0, "format_upgrade", lambda r: (r["body"].update(rails=mainnet_rails), with_deposit_day(r)))
        mainnet_upgrade_with_deposit_day["journals"][0]["lines"] = mainnet_upgrade_with_deposit_day["journals"][0]["lines"][:3]
        stranger = copy.deepcopy(doc)
        tail = json.loads(stranger["journals"][0]["lines"][-1]["line"])
        entry = json.loads(stranger["journals"][0]["lines"][first(stranger["journals"][0]["lines"], "deposit_suspense")]["line"])
        entry["body"].update(reason="unknown_origin", identity=dict(entry["body"]["identity"], txid="5e" * 32))
        stranger["journals"][0]["lines"].append({"line": canonical(dict(entry, gen=tail["gen"], seq=tail["seq"] + 1, time=tail["time"])), "hash": ""})
        stranger["journals"][0]["lines"] = rechain(stranger["journals"][0]["lines"], len(stranger["journals"][0]["lines"]) - 1)
        for what, (planted, fragment, *also) in {
            "a format_upgrade to mainnet rails": (upgraded, "never moves a journal to mainnet rails"),
            "a spec 1m record in a test journal": (appended, "funding_stop exists only in a mainnet journal"),
            "an unknown_origin suspense entry in a test journal": (stranger, "deposit_suspense.reason has its type and grammar"),
            "a limits_changed with deposit_day in a test journal": (plant(doc, 0, "limits_changed", with_deposit_day, 1), ZS_NAMES["four"], ["each limits_changed signature verifies against its operator key (Ed25519, RFC 8032)"]),
            "a format_upgrade with deposit_day": (plant(doc, 0, "format_upgrade", with_deposit_day), ZS_NAMES["four"]),
            "a format_upgrade to mainnet rails with deposit_day": (mainnet_upgrade_with_deposit_day, ZS_NAMES["four"], ["never moves a journal to mainnet rails"]),
            "a format-2 launch with deposit_day in a test journal": (plant(doc, 1, "launch", with_deposit_day), ZS_NAMES["four"]),
        }.items():
            path = Path(tmp) / "fmt2-mainnet.json"
            path.write_text(json.dumps(planted))
            outcome = refused_exactly([LINES, path, MAINNET], fragment, also[0] if also else ())
            if outcome:
                fails += 1
                print(f"FAIL {what}: {outcome}")
        for failure in cross_rail_nonce_checks():
            fails += 1
            print(f"FAIL cross-rail nonce reservation: {failure}")
        for failure in gas_credit_problems():
            fails += 1
            print(f"FAIL a gas-asset credit: {failure}")
        refusing, taking = mainnet_plants()
        refusing.update(mainnet_generic_plants())
        for what, (build, fragment, *also) in refusing.items():
            path = Path(tmp) / "mainnet.json"
            path.write_text(json.dumps(build()))
            outcome = refused_mainnet(path, fragment, also[0] if also else ())
            if outcome:
                fails += 1
                print(f"FAIL {what}: {outcome}")
        for what, build in taking.items():
            path = Path(tmp) / "mainnet-taken.json"
            path.write_text(json.dumps(build()))
            r = oracle([str(LINES), str(LINES_FORMAT_2), str(path)])
            if r.returncode != 0:
                fails += 1
                named = [line for line in r.stdout.splitlines() if line.startswith("FAIL")][:3] or r.stderr.strip().splitlines()[-1:]
                print(f"FAIL {what} is refused: {named}")
            else:
                CONFIRMED["mainnet taken"] += 1
        for failure in expiry_clock_problems():
            fails += 1
            print(f"FAIL the unprepared age's clock: {failure}")
        for failure in secp_problems():
            fails += 1
            print(f"FAIL secp256k1: {failure}")
        if PILOT_ETH.read_text() != pilot_eth_rendered():
            fails += 1
            print("FAIL the pilot-eth vectors are not the generator's output: run python3 -I check/journal_lines_selftest.py --write-pilot-eth")
        cert_sweep = copy.deepcopy(doc)
        tail = json.loads(cert_sweep["journals"][0]["lines"][-1]["line"])
        sweep = {"amount": "1000000", "client_id": 1, "rail": "USDT/ethereum-anvil", "source": eth_address("deposit address")}
        cert_sweep["journals"][0]["lines"].append({"line": canonical(dict(tail, kind="sweep_requested", account=modules()[0].ledger_id("01", "USDT"), body=sweep, seq=tail["seq"] + 1)), "hash": ""})
        cert_sweep["journals"][0]["lines"] = rechain(cert_sweep["journals"][0]["lines"], len(cert_sweep["journals"][0]["lines"]) - 1)
        path = Path(tmp) / "fmt2-sweep.json"
        path.write_text(json.dumps(cert_sweep))
        outcome = refused_exactly([LINES, path, MAINNET], ZR_NAMES["test"], ["a record names a ledger id only in a ledger's own kinds"])
        if outcome:
            fails += 1
            print(f"FAIL sweep_requested in the cert_sweep shape: {outcome}")
        refusing, taking = pilot_eth_plants()
        for what, (journal, control, fault, fragment, also) in refusing.items():
            path = Path(tmp) / "pilot-eth.json"
            path.write_text(json.dumps(pilot_mutated(journal, *control)()))
            outcome = pilot_eth_taken(path)
            if outcome:
                fails += 1
                print(f"FAIL {what}: its valid control is refused: {outcome}")
                continue
            path.write_text(json.dumps(pilot_mutated(journal, *control, *fault)()))
            outcome = refused_exactly([LINES, LINES_FORMAT_2, LINES_MAINNET, LINES_FAUCET, path], fragment, also)
            if outcome:
                fails += 1
                print(f"FAIL {what}: {outcome}")
            else:
                CONFIRMED["pilot-eth refused"] += 1
        for what, (journal, steps) in taking.items():
            path = Path(tmp) / "pilot-eth-taken.json"
            path.write_text(json.dumps(pilot_mutated(journal, *steps)()))
            outcome = pilot_eth_taken(path)
            if outcome:
                fails += 1
                print(f"FAIL {what} is refused: {outcome}")
            else:
                CONFIRMED["pilot-eth taken"] += 1
        for failure in kill_switch_problems(tmp):
            fails += 1
            print(f"FAIL kill switches: {failure}")
    if fails:
        sys.exit(f"{fails} failed")
    print(f"PASS: each of the {len(modules()[0].STAGES)} stages of the mainnet vectors takes its own form and refuses every other form and every mix of two forms by their fields, and stage S2 refuses each new kind and a house account on an attempt kind ({CONFIRMED['stage']} judgements); RFC 8032's test vectors 1 and 2 sign and verify; BIP 350's addresses and Keccak-256 check; the journal line oracle takes the published vectors and refuses {CONFIRMED['refused']} planted journals, each by the check that names its breach, and takes {CONFIRMED['taken']} journals that bend no rule; of the spec 1m mainnet journal it refuses {CONFIRMED['mainnet refused']} planted journals, each by exactly the checks it names ({CONFIRMED['more than one check']} name more than one), and takes {CONFIRMED['mainnet taken']}; of the plan 1zr pilot-eth journals it refuses {CONFIRMED['pilot-eth refused']} planted journals, each after its valid control is taken, by exactly the checks it names, and takes {CONFIRMED['pilot-eth taken']}; of the plan 1zt kill-switch journals it refuses {CONFIRMED['kill-switch refused']} planted journals, each after its valid control is taken, by exactly the checks it names, and takes {CONFIRMED['kill-switch taken']}; anvil's test keys derive their addresses and RFC 6979 signs as published; a format-1 account whose random id starts with ff stays a user account")


def expiry_clock_problems():
    jl = modules()[0]
    problems = []
    r = jl.Replay()
    w = jl.Withdrawal("0000000000000000000000000000a001", {"rail": "BTC/bitcoin", "to": "bc1q", "amount": "20000", "fee": "0"})
    w.state = "in_flight"
    w.authorized[2] = {"kind": "bump"}
    w.auth_time[2] = w.auth_high[2] = jl.instant("2026-11-21T01:00:00.000000Z")
    r.aging[27] = w
    def at(t):
        return {"time": f"2026-11-21T{t}:00.000000Z"}
    r.advance_time(at("01:10"))
    if w.auth_high[2] != jl.instant(at("01:10")["time"]):
        problems.append("an open withdrawal's unprepared bump does not take a later record's time")
    w.state = "completed"
    r.advance_time(at("02:41"))
    if w.auth_high[2] != jl.instant(at("01:10")["time"]):
        problems.append("a closed withdrawal's unprepared bump took a record's time after it closed, as the writer does not (ledgers.rs inventory_tick)")
    w.state = "in_flight"
    r.advance_time(at("01:20"))
    if w.auth_high[2] != jl.instant(at("01:20")["time"]):
        problems.append("a reopened withdrawal's unprepared bump does not take a record's time again")
    pre_tick = getattr(jl, "PRE_TICK_KINDS", None)
    if pre_tick is None:
        return problems + ["the checker names no kinds that tick their time before they are booked"]
    if "withdrawal_completed" in pre_tick or "withdrawal_failed" in pre_tick:
        problems.append("a completion or failure that closes a withdrawal ticks its own time first, which the writer does not")
    if "attempt_resolved" not in pre_tick or "withdrawal_prepared" not in pre_tick:
        problems.append("a resolution or a preparation does not tick its time before it is booked, as the writer does")
    return problems


def reuse_nonce(doc):
    doc = copy.deepcopy(doc)
    lines = doc["journals"][0]["lines"]
    a, b = first(lines, "house_adjusted"), first(lines, "house_adjusted", 1)
    secrets = [bytes.fromhex(s) for s in doc["operator_secrets"]]
    sys.path.insert(0, str(HERE))
    import ed25519_rfc8032 as ed
    record = json.loads(lines[b]["line"])
    record["body"]["nonce"] = json.loads(lines[a]["line"])["body"]["nonce"]
    unsigned = {k: v for k, v in record["body"].items() if k != "operators"}
    message = b"fbx-house-adjusted-v1" + canonical(unsigned).encode()
    keys = sorted((ed.secret_to_public(s).hex(), s) for s in secrets)
    record["body"]["operators"] = [{"operator": k, "signature": ed.sign(s, message).hex()} for k, s in keys]
    lines[b] = {"line": canonical(record), "hash": ""}
    doc["journals"][0]["lines"] = rechain(lines, b)
    return doc

KILL_SWITCHES = TESTS / "record_lines_kill_switches.json"
SWITCH_KINDS = ("market_halt", "deposits_stop", "withdrawals_stop")
SWITCH_TAGS = {kind: ("fbx-" + kind.replace("_", "-") + "-v1").encode() for kind in SWITCH_KINDS}
SWITCH_JOURNALS = ("mainnet_switches", "rehearsal_switches", "rehearsal_profile")
SWITCH_GEN = {name: label_hex(f"kill-switch {name} generation", 32) for name in SWITCH_JOURNALS}
SWITCH_GEN_2 = label_hex("kill-switch mainnet_switches generation 2", 32)
SWITCH_CUTS = (("kill_switches", "mainnet_switches", "withdrawals 1"), ("kill_switches_rehearsal", "rehearsal_switches", "deposits"), ("kill_switches_recovered", "mainnet_switches", "recovery"))
ZT_NAMES = {
    "test": "a kill switch exists only in a pilot-rules journal",
    "stop": "a stop's stop is null and a resume's is a position",
    "signers": "a stop is signed by one of the generation's operator keys and a resume by both",
    "verifies": "each kill switch signature verifies over its tag",
    "off": "a stop is taken only while its switch is off",
    "active": "a resume names its own switch's active stop",
    "stop_nonce": "a stop's nonce is new to the stop domain",
    "resume_nonce": "a resume's nonce is new to the resume domain",
    "profile": "a certification profile journal never resumes trading",
    "profile_launch": "certification_profile is true, and only in a pilot-rules launch",
    "skip": "a seal_skipped names clock, records, outcome, late or restart, or market_halted",
    "scope": "a kill switch covers the whole pilot",
}


class StopOf:
    def __init__(self, name):
        self.name = name


def switch(kind, on, label, time, signers=None, stop=None, nonce=None):
    scope = {"book": "BTC-USDT"} if kind == "market_halt" else {"rail": None}
    spec = mk(kind, dict(scope, nonce=label_hex("nonce " + (nonce or label), 32), on=on, operators=[], stop=StopOf(stop) if stop else None), time, name=label)
    spec["signers"] = signers if signers is not None else ([0] if on else [0, 1])
    return spec


def halted_skip(time, scheduled, name):
    return mk("seal_skipped", {"book": "BTC-USDT", "reason": "market_halted", "scheduled": scheduled}, time, name=name)


def switch_specs(name):
    jl, _, ed = modules()
    operators = sorted(ed.secret_to_public(bytes.fromhex(s)).hex() for s in SECRETS)
    sets = {
        "mainnet_switches": (("BTC/bitcoin", "ETH/ethereum", "USDT/ethereum"), TETHER),
        "rehearsal_switches": (("BTC/bitcoin-testnet4", "ETH/ethereum-sepolia", "USDT/ethereum-sepolia"), SEPOLIA_TOKEN),
        "rehearsal_profile": (("BTC/bitcoin-regtest", "ETH/ethereum-anvil", "USDT/ethereum-anvil"), eth_address("tusdt on anvil")),
    }
    (btc_rail, eth_rail, usdt_rail), token = sets[name]
    rails = [{"minimum": "10000", "rail": btc_rail, "token": None}, {"minimum": "0", "rail": eth_rail, "token": None}, {"minimum": "1000000", "rail": usdt_rail, "token": token}]
    launch = {"assets": jl.ASSETS_2, "limits": copy.deepcopy(PILOT_FIVE_LIMITS), "markets": PILOT_MARKETS, "operators": operators, "rails": rails, "rule_version": 2}
    if name != "mainnet_switches":
        launch["pilot_rules"] = True
    if name == "rehearsal_profile":
        launch["certification_profile"] = True
    specs = [mk("launch", launch, at(0), name="launch"), mk("book_listed", dict(jl.LISTING, rule_version=2), at(0), name="listed")]
    if name == "mainnet_switches":
        specs += [
            switch("market_halt", True, "halt 1", at(1), [0]),
            switch("market_halt", False, "resume halt 1", at(2), stop="halt 1"),
            switch("market_halt", True, "halt 2", at(2), [1]),
            switch("deposits_stop", True, "deposits 1", at(3), [0]),
            switch("withdrawals_stop", True, "withdrawals 1", at(4), [1], nonce="resume halt 2"),
            switch("market_halt", False, "resume halt 2", at(5), stop="halt 2"),
            mk("rail_paused", {"cause": "operator", "nonce": label_hex("nonce resume deposits 1", 32), "operators": [], "rail": btc_rail}, at(5), name="pause") | {"signers": [0]},
            switch("deposits_stop", False, "resume deposits 1", at(6), stop="deposits 1"),
            mk("region_loss_recovery", {}, at(7), name="recovery") | {"gen": SWITCH_GEN_2},
            switch("withdrawals_stop", False, "resume withdrawals 1", at(8), stop="withdrawals 1"),
            switch("withdrawals_stop", True, "withdrawals 2", at(8), [0]),
        ]
    elif name == "rehearsal_switches":
        specs += [
            switch("market_halt", True, "halt", at(1), [1]),
            switch("deposits_stop", True, "deposits", at(1), [0]),
            halted_skip(at(1, 1), at(1, 1), "skip"),
            switch("market_halt", False, "resume halt", at(2), stop="halt"),
            switch("deposits_stop", False, "resume deposits", at(2), stop="deposits"),
            switch("withdrawals_stop", True, "withdrawals", at(3), [1]),
        ]
    else:
        specs += [
            switch("market_halt", True, "halt", at(0), [0]),
            halted_skip(at(1), at(1), "skip"),
            switch("deposits_stop", True, "deposits", at(2), [1]),
            switch("deposits_stop", False, "resume deposits", at(3), stop="deposits"),
        ]
    return specs


def switch_journal(name, specs):
    jl, _, ed = modules()
    keys = sorted((ed.secret_to_public(bytes.fromhex(s)).hex(), bytes.fromhex(s)) for s in SECRETS)
    tags = dict(SWITCH_TAGS, rail_paused=b"fbx-rail-paused-v1")
    named = {}
    items, gen, launch_hash = [], SWITCH_GEN[name], ""
    for n, spec in enumerate(specs, 1):
        kind = spec["kind"]
        body = copy.deepcopy(spec["body"])
        if kind == "region_loss_recovery":
            parent = json.loads(items[-1]["line"])
            gen = spec["gen"]
            body = {"orphaned": [], "parent_gen": parent["gen"], "parent_hash": items[-1]["hash"], "parent_seq": parent["seq"]}
        if spec.get("name"):
            named[spec["name"]] = {"gen": gen, "seq": n}
        if isinstance(body.get("stop"), StopOf):
            body["stop"] = named[body["stop"].name]
        if kind in tags:
            unsigned = {k: v for k, v in body.items() if k != "operators" and k not in spec.get("unsigned_drop", ())}
            message = spec.get("tag", tags[kind]) + (spec.get("launch", launch_hash) + spec.get("sign_gen", gen)).encode() + canonical(unsigned).encode()
            body["operators"] = [{"operator": keys[i][0], "signature": ed.sign(keys[i][1], message).hex()} if i in (0, 1) else stranger_signature(message) for i in spec["signers"]]
            if not spec.get("unsorted"):
                body["operators"].sort(key=lambda o: o["operator"])
            if spec.get("bad_signature"):
                sig = body["operators"][0]["signature"]
                body["operators"][0]["signature"] = sig[:-2] + ("00" if sig[-2:] != "00" else "01")
        for field in spec.get("drop", ()):
            del body[field]
        body.update(spec.get("extra", {}))
        record = {"account": spec["account"], "body": body, "fmt": 2, "gen": gen, "kind": kind, "prev": items[-1]["hash"] if items else "0" * 64, "seq": n, "time": spec["time"]}
        record.update(spec.get("envelope", {}))
        line = canonical(record)
        items.append({"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()})
        if kind == "launch":
            launch_hash = items[-1]["hash"]
    return {"name": name, "lines": items}


def switch_mutated(journal, *steps):
    def build():
        journals = []
        for name in SWITCH_JOURNALS:
            specs = switch_specs(name)
            if name == journal:
                for step in steps:
                    step(specs)
            journals.append(switch_journal(name, specs))
        return {"operator_secrets": SECRETS, "journals": journals}
    return build


def kill_switches_rendered():
    return render(switch_mutated(None)())


def switch_taken(path):
    r = oracle([str(LINES), str(LINES_FORMAT_2), str(LINES_MAINNET), str(LINES_FAUCET), str(PILOT_ETH), str(path)])
    if r.returncode == 0:
        return None
    return [line for line in r.stdout.splitlines() if line.startswith("FAIL")][:3] or r.stderr.strip().splitlines()[-1:]


def kill_switch_plants():
    """Each plant names the journal, its valid control, the fault and the checks it must fail by.
    The control is the published journal unless the fault needs another one first."""
    Z = ZT_NAMES
    other = label_hex("another journal's launch", 64)
    refusing = {
        "a stop signed by a stranger's key": ("mainnet_switches", (), (put("halt 1", signers=[2]),), Z["signers"], ()),
        "a stop whose signature does not verify": ("mainnet_switches", (), (put("halt 1", bad_signature=True),), Z["verifies"], ()),
        "a stop with two signatures": ("mainnet_switches", (), (put("deposits 1", signers=[0, 1]),), Z["signers"], ()),
        "a stop with no signature": ("mainnet_switches", (), (put("withdrawals 2", signers=[]),), "withdrawals_stop.operators has its type and grammar", ()),
        "a resume signed by one key": ("mainnet_switches", (), (put("resume halt 1", signers=[0]),), Z["signers"], ()),
        "a resume signed twice by the same key": ("mainnet_switches", (), (put("resume halt 1", signers=[1, 1]),), Z["signers"], ()),
        "a resume with its keys falling": ("mainnet_switches", (), (put("resume halt 1", signers=[1, 0], unsorted=True),), Z["signers"], ()),
        "a resume signed by a stranger and one key": ("mainnet_switches", (), (put("resume deposits 1", signers=[0, 2]),), Z["signers"], ()),
        "a resume signed over the parent generation after a recovery": ("mainnet_switches", (), (put("resume withdrawals 1", sign_gen=SWITCH_GEN["mainnet_switches"]),), Z["verifies"], ()),
        "a stop signed for another journal's launch": ("mainnet_switches", (), (put("halt 2", launch=other),), Z["verifies"], ()),
        "a deposits stop signed with the market halt's tag": ("mainnet_switches", (), (put("deposits 1", tag=SWITCH_TAGS["market_halt"]),), Z["verifies"], ()),
        "a resume signed with another kind's tag": ("mainnet_switches", (), (put("resume halt 1", tag=b"fbx-rail-resumed-v1"),), Z["verifies"], ()),
        "a reassertion journaled as a second stop": ("mainnet_switches", (), (after("halt 2", switch("market_halt", True, "halt 2 again", at(2), [0])),), Z["off"], ()),
        "a resume naming the stop already resumed": ("mainnet_switches", (), (fields("resume halt 2", stop=StopOf("halt 1")),), Z["active"], ()),
        "a resume naming another switch's stop": ("mainnet_switches", (), (fields("resume deposits 1", stop=StopOf("halt 2")),), Z["active"], ()),
        "a resume naming a position that is no stop": ("mainnet_switches", (drop("withdrawals 2"),), (fields("resume withdrawals 1", stop={"gen": SWITCH_GEN["mainnet_switches"], "seq": 4}),), Z["active"], ()),
        "a resume naming its stop's seq in another generation": ("mainnet_switches", (drop("withdrawals 2"),), (fields("resume withdrawals 1", stop={"gen": SWITCH_GEN_2, "seq": 7}),), Z["active"], ()),
        "a resume naming a parent-generation position past the recovery's parent, which no record holds": ("mainnet_switches", (drop("withdrawals 2"),), (fields("resume withdrawals 1", stop={"gen": SWITCH_GEN["mainnet_switches"], "seq": 11}),), Z["active"], ()),
        "a resume while the switch is off": ("mainnet_switches", (), (after("resume deposits 1", switch("deposits_stop", False, "resume deposits again", at(6), stop="deposits 1")),), Z["active"], ()),
        "a stop reusing a stop nonce": ("mainnet_switches", (), (fields("deposits 1", nonce=label_hex("nonce halt 1", 32)),), Z["stop_nonce"], ()),
        "a stop reusing another switch's stop nonce after its resume": ("mainnet_switches", (), (fields("withdrawals 2", nonce=label_hex("nonce deposits 1", 32)),), Z["stop_nonce"], ()),
        "a resume reusing a resume nonce": ("mainnet_switches", (), (fields("resume deposits 1", nonce=label_hex("nonce resume halt 1", 32)),), Z["resume_nonce"], ()),
        "a resume reusing a resume nonce across a recovery": ("mainnet_switches", (), (fields("resume withdrawals 1", nonce=label_hex("nonce resume halt 2", 32)),), Z["resume_nonce"], ()),
        "a stop carrying a stop position": ("mainnet_switches", (), (fields("halt 2", stop=StopOf("halt 1")),), Z["stop"], ()),
        "a resume with a null stop": ("mainnet_switches", (), (fields("resume deposits 1", stop=None),), Z["stop"], [Z["active"]]),
        "a stop with an account": ("mainnet_switches", (), (put("halt 1", account=SEAT_A),), "market_halt's account is null", ()),
        "a stop without its stop field": ("mainnet_switches", (), (put("withdrawals 2", drop=("stop",)),), "withdrawals_stop has exactly its fields", ()),
        "a stop with an extra field": ("mainnet_switches", (), (put("withdrawals 2", extra={"evidence": "x"}),), "withdrawals_stop has exactly its fields", ()),
        "a stop with a book": ("mainnet_switches", (), (put("withdrawals 2", extra={"book": "BTC-USDT"}),), "withdrawals_stop has exactly its fields", ["a record about no book has no book field"]),
        "a nonce of 31 hex": ("mainnet_switches", (), (fields("withdrawals 2", nonce="0" * 31),), "withdrawals_stop.nonce has its type and grammar", ()),
        "a nonce in upper case": ("mainnet_switches", (), (fields("withdrawals 2", nonce="A" * 32),), "withdrawals_stop.nonce has its type and grammar", ()),
        "on as a string": ("mainnet_switches", (), (fields("withdrawals 2", on="true"),), "withdrawals_stop.on has its type and grammar", ()),
        "a stop position of seq 0": ("mainnet_switches", (), (fields("resume deposits 1", stop={"gen": SWITCH_GEN["mainnet_switches"], "seq": 0}),), "deposits_stop.stop has its type and grammar", ()),
        "a market_halted skip while the halt is off": ("rehearsal_switches", (), (after("resume halt", halted_skip(at(2), at(2, 1), "late skip")),), Z["skip"], ()),
        "a skip reason no record names": ("rehearsal_switches", (), (fields("skip", reason="halted"),), Z["skip"], ()),
        "a certification profile resuming its market": ("rehearsal_profile", (), (after("resume deposits", switch("market_halt", False, "resume halt", at(4), stop="halt")),), Z["profile"], ()),
        "a certification profile that is false": ("rehearsal_profile", (), (edit("launch", lambda s: s["body"].update(certification_profile=False)),), Z["profile_launch"], ()),
    }
    halt_3 = switch("market_halt", True, "halt 3", at(9), [0])
    scoped = lambda: (after("withdrawals 2", halt_3),)
    refusing.update({
        "a market halt of another book": ("mainnet_switches", scoped(), (fields("halt 3", book="ETH-USDT"),), Z["scope"], ()),
        "a market halt resume of another book": ("mainnet_switches", (), (fields("resume halt 2", book="ETH-USDT"),), Z["scope"], ()),
        "a market halt whose book is no book id": ("mainnet_switches", scoped(), (fields("halt 3", book="btc-usdt"),), "market_halt.book has its type and grammar", ()),
        "a market halt with a null book": ("mainnet_switches", scoped(), (fields("halt 3", book=None),), "market_halt.book has its type and grammar", ()),
        "a market halt without its book": ("mainnet_switches", scoped(), (put("halt 3", drop=("book",)),), "market_halt has exactly its fields", ()),
        "a market halt with a rail": ("mainnet_switches", scoped(), (fields("halt 3", rail=None),), "market_halt has exactly its fields", ()),
        "a withdrawals stop of one rail": ("mainnet_switches", (), (fields("withdrawals 2", rail="BTC/bitcoin"),), Z["scope"], ()),
        "a deposits resume of one rail": ("mainnet_switches", (), (fields("resume deposits 1", rail="USDT/ethereum"),), Z["scope"], ()),
        "a withdrawals stop whose rail is no rail id": ("mainnet_switches", (), (fields("withdrawals 2", rail="nowhere"),), "withdrawals_stop.rail has its type and grammar", ()),
        "a withdrawals stop without its rail": ("mainnet_switches", (), (put("withdrawals 2", drop=("rail",)),), "withdrawals_stop has exactly its fields", ()),
        "a deposits stop with a book": ("mainnet_switches", (), (fields("withdrawals 2", book="BTC-USDT"),), "withdrawals_stop has exactly its fields", ["a record about no book has no book field"]),
        "a withdrawals stop whose signature leaves out its rail": ("mainnet_switches", (), (put("withdrawals 2", unsigned_drop=("rail",)),), Z["verifies"], ()),
        "a market halt whose signature leaves out its book": ("mainnet_switches", scoped(), (put("halt 3", unsigned_drop=("book",)),), Z["verifies"], ()),
    })
    taking = {
        "an ordinary journal that halts right after book_listed resumes": ("rehearsal_profile", (edit("launch", lambda s: s["body"].pop("certification_profile")), after("resume deposits", switch("market_halt", False, "resume halt", at(4), stop="halt")))),
        "a one-key stop by either key and a resume at once after it": ("mainnet_switches", (after("withdrawals 2", switch("withdrawals_stop", False, "resume withdrawals 2", at(9), stop="withdrawals 2"), switch("withdrawals_stop", True, "withdrawals 3", at(9), [1])),)),
    }
    return refusing, taking


def switch_test_journal_plants():
    """A kill switch, a halted skip and a certification profile in an ordinary test journal, and a
    kill switch in record format 1: each with its valid control, the published file."""
    jl = modules()[0]
    format_2 = json.loads(LINES_FORMAT_2.read_text())
    format_1 = json.loads(LINES.read_text())
    def appended(doc, journal, kind, body, fmt=2):
        doc = copy.deepcopy(doc)
        lines = doc if journal is None else doc["journals"][journal]["lines"]
        tail = json.loads(lines[-1]["line"])
        lines.append({"line": canonical(dict(tail, kind=kind, account=None, body=body, fmt=fmt, seq=tail["seq"] + 1)), "hash": ""})
        rechained = rechain(lines, len(lines) - 1)
        if journal is None:
            return rechained
        doc["journals"][journal]["lines"] = rechained
        return doc
    halt = {"book": "BTC-USDT", "nonce": "5a" * 16, "on": True, "operators": [{"operator": "00" * 32, "signature": "00" * 64}], "stop": None}
    stop = {"nonce": "5a" * 16, "on": True, "operators": [{"operator": "00" * 32, "signature": "00" * 64}], "rail": None, "stop": None}
    skip_journal = next(i for i, j in enumerate(format_2["journals"]) if any(json.loads(x["line"])["kind"] == "seal_skipped" for x in j["lines"]))
    return {
        "a market_halt in an ordinary test journal": ((LINES, None), (LINES, appended(format_2, 1, "market_halt", halt)), ZT_NAMES["test"], ()),
        "a withdrawals_stop in an ordinary test journal": ((LINES, None), (LINES, appended(format_2, 1, "withdrawals_stop", stop)), ZT_NAMES["test"], ()),
        "a market_halt in record format 1": ((LINES, None), (appended(format_1, None, "market_halt", halt, fmt=1), None), "market_halt exists only in format 2", ()),
        "a market_halted skip in an ordinary test journal": ((LINES, None), (LINES, plant(format_2, skip_journal, "seal_skipped", body(reason="market_halted"))), ZT_NAMES["skip"], ()),
        "a certification profile in an ordinary test journal's launch": ((LINES, None), (LINES, plant(format_2, 1, "launch", lambda r: r["body"].update(certification_profile=True))), ZT_NAMES["profile_launch"], ()),
    }


def orphaned_tail(tail):
    """The mainnet kill-switch journal through its tenth record, a deposits stop on an eleventh
    record that a region_loss_recovery with the tenth as its parent then orphans, and `tail` in
    the recovery's generation: the lines a journal holds across a real orphaned tail."""
    base = switch_specs("mainnet_switches")[:10]
    orphaned = switch_journal("mainnet_switches", base + [switch("deposits_stop", True, "orphaned stop", at(7), [0])])["lines"]
    recovered = switch_journal("mainnet_switches", base + [mk("region_loss_recovery", {}, at(7), name="recovery") | {"gen": SWITCH_GEN_2}] + tail)["lines"]
    doc = switch_mutated(None)()
    doc["journals"][SWITCH_JOURNALS.index("mainnet_switches")]["lines"] = orphaned[:11] + recovered[10:]
    return doc


def orphaned_tail_plants(tmp):
    """A stop on a tail a recovery orphans is not active in the recovery's generation: a resume
    naming it is refused, and its nonce is free again in the stop domain (plan 1zt section 5.1,
    decisions 5 and 6)."""
    failures = []
    path = Path(tmp) / "orphaned-tail.json"
    resume = switch("deposits_stop", False, "resume orphaned stop", at(8))
    resume["body"]["stop"] = {"gen": SWITCH_GEN["mainnet_switches"], "seq": 11}
    again = switch("deposits_stop", True, "stop again", at(8), [1], nonce="orphaned stop")
    for what, tail in (("the orphaned tail and its recovery", []), ("a stop reusing the orphaned stop's nonce", [again])):
        path.write_text(json.dumps(orphaned_tail(tail)))
        outcome = switch_taken(path)
        if outcome:
            failures.append(f"{what} is refused: {outcome}")
        else:
            CONFIRMED["kill-switch taken"] += 1
    path.write_text(json.dumps(orphaned_tail([resume])))
    outcome = refused_exactly([LINES, LINES_FORMAT_2, LINES_MAINNET, LINES_FAUCET, PILOT_ETH, path], ZT_NAMES["active"])
    if outcome:
        failures.append(f"a resume naming a stop on a tail the recovery orphaned: {outcome}")
    else:
        CONFIRMED["kill-switch refused"] += 1
    return failures


def kill_switch_snapshot_problems():
    """The kill-switch fixtures against the line checker's replay at their cuts, and each snapshot
    plant refused by exactly the comparison it breaks."""
    jl = modules()[0]
    failures = []
    doc = json.loads(KILL_SWITCHES.read_text())
    for fixture, name, label in SWITCH_CUTS:
        journal = jl.Journal(f"{fixture} snapshot", stage=jl.MAINNET_FILE_STAGE)
        with contextlib.redirect_stdout(io.StringIO()):
            failed = jl.run(journal, doc["journals"][SWITCH_JOURNALS.index(name)]["lines"])
        if failed:
            failures.append(f"{name} replay failed before the snapshot checks")
            continue
        state = json.loads((HERE / f"snapshot_encoding_4_{fixture}_state.json").read_text())
        baseline = jl.snapshot_pilot_checks(journal, state)
        if not all(baseline.values()):
            failures.append(f"{fixture} baseline: {[k for k, v in baseline.items() if not v]}")
        if fixture != "kill_switches":
            continue
        switches = state["pilot"]["kill_switches"]
        if not all(switches.values()):
            failures.append("the mainnet kill-switch fixture does not hold all three switches on")
        plants = {
            "an omitted active stop": (lambda s: s["pilot"]["kill_switches"].update(deposits_stop=None), "snapshot kill switches match replay"),
            "an active stop at a resumed stop's position": (lambda s: s["pilot"]["kill_switches"]["market_halt"].update(position={"gen": s["position"]["gen"], "seq": 3}), "snapshot kill switches match replay"),
            "an omitted stop nonce": (lambda s: s["pilot"]["switch_nonces"]["stop"].pop(), "snapshot switch nonces match replay"),
            "an omitted resume nonce": (lambda s: s["pilot"]["switch_nonces"]["resume"].pop(), "snapshot switch nonces match replay"),
            "a held arrival the journal does not hold": (lambda s: s["pilot"]["held"].append([{"gen": s["position"]["gen"], "seq": 3}, "{}", 1, SEAT_A]), "snapshot held arrivals match replay"),
            "a certification profile the launch does not carry": (lambda s: s["pilot"].update(certification_profile=True), "snapshot certification profile matches replay"),
        }
        for what, (change, expected) in plants.items():
            changed = copy.deepcopy(state)
            change(changed)
            refused = {k for k, ok in jl.snapshot_pilot_checks(journal, changed).items() if not ok}
            if refused != {expected}:
                failures.append(f"kill-switch snapshot plant {what}: refused by {sorted(refused)}")
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        jl.check_kill_switches(KILL_SWITCHES)
    lines = out.getvalue().splitlines()
    for fixture, name, _ in SWITCH_CUTS:
        if f"PASS {fixture.replace('_', ' ')} snapshot fixture: encoded bytes and digest match" not in lines:
            failures.append(f"the line checker does not compare the {fixture} fixture's bytes")
        if not any(line.startswith(f"PASS kill-switch journal {name} snapshot snapshot_encoding_4_{fixture}_state.json: ") for line in lines):
            failures.append(f"the line checker does not apply the {fixture} fixture to {name}")
    return failures


def kill_switch_problems(tmp):
    failures = []
    jl = modules()[0]
    for flag in ("HALT_EFFECTS_LATER", "DEPOSIT_STOP_EFFECTS_LATER", "WITHDRAWAL_STOP_EFFECTS_LATER"):
        if getattr(jl, flag, None) is not True:
            failures.append(f"check/journal_lines.py does not state {flag} = True: slice 0 builds no effect of a switch (plan 1zt section 5.1, decision 12)")
    if KILL_SWITCHES.read_text() != kill_switches_rendered():
        failures.append("the kill-switch vectors are not the generator's output: run python3 -I check/journal_lines_selftest.py --write-kill-switches")
    path = Path(tmp) / "kill-switches.json"
    path.write_text(kill_switches_rendered())
    outcome = switch_taken(path)
    if outcome:
        failures.append(f"the published kill-switch journals are refused: {outcome}")
    refusing, taking = kill_switch_plants()
    for what, (journal, control, fault, fragment, also) in refusing.items():
        path.write_text(json.dumps(switch_mutated(journal, *control)()))
        outcome = switch_taken(path)
        if outcome:
            failures.append(f"{what}: its valid control is refused: {outcome}")
            continue
        path.write_text(json.dumps(switch_mutated(journal, *control, *fault)()))
        outcome = refused_exactly([LINES, LINES_FORMAT_2, LINES_MAINNET, LINES_FAUCET, PILOT_ETH, path], fragment, also)
        if outcome:
            failures.append(f"{what}: {outcome}")
        else:
            CONFIRMED["kill-switch refused"] += 1
    for what, (journal, steps) in taking.items():
        path.write_text(json.dumps(switch_mutated(journal, *steps)()))
        outcome = switch_taken(path)
        if outcome:
            failures.append(f"{what} is refused: {outcome}")
        else:
            CONFIRMED["kill-switch taken"] += 1
    for what, ((control_1, control_2), (fault_1, fault_2), fragment, also) in switch_test_journal_plants().items():
        def paths(first, second):
            out = []
            for i, doc in enumerate((first, second if second is not None else LINES_FORMAT_2)):
                if isinstance(doc, Path):
                    out.append(doc)
                else:
                    p = Path(tmp) / f"test-journal-{i}.json"
                    p.write_text(json.dumps(doc))
                    out.append(p)
            return out + [LINES_MAINNET, LINES_FAUCET, PILOT_ETH, KILL_SWITCHES]
        control = oracle([str(p) for p in paths(control_1, control_2)])
        if control.returncode != 0:
            failures.append(f"{what}: its valid control is refused")
            continue
        outcome = refused_exactly(paths(fault_1, fault_2), fragment, also)
        if outcome:
            failures.append(f"{what}: {outcome}")
        else:
            CONFIRMED["kill-switch refused"] += 1
    failures.extend(orphaned_tail_plants(tmp))
    failures.extend(kill_switch_snapshot_problems())
    return failures


def kill_switch_fixtures():
    """Each kill-switch fixture's state as the line checker's replay gives it at its cut."""
    jl = modules()[0]
    doc = json.loads(KILL_SWITCHES.read_text())
    out = {}
    for fixture, name, label in SWITCH_CUTS:
        seq = find(switch_specs(name), label) + 1
        journal = jl.Journal(f"{fixture} snapshot", stage=jl.MAINNET_FILE_STAGE)
        with contextlib.redirect_stdout(io.StringIO()):
            jl.run(journal, doc["journals"][SWITCH_JOURNALS.index(name)]["lines"][:seq])
        out[fixture] = replay_state(journal, seq)
    return out



if __name__ == "__main__":
    if sys.argv[1:] == ["--write-mainnet"]:
        MAINNET.write_text(render(mainnet_doc(mainnet_specs())))
    elif sys.argv[1:] == ["--write-pilot-eth"]:
        PILOT_ETH.write_text(pilot_eth_rendered())
    elif sys.argv[1:] == ["--write-snapshots"]:
        write_snapshot_fixtures()
    elif sys.argv[1:] == ["--write-kill-switches"]:
        KILL_SWITCHES.write_text(kill_switches_rendered())
    else:
        main()
