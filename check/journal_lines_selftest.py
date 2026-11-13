import copy
import hashlib
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHECK = HERE / "journal_lines.py"
TESTS = HERE.parent / "crates" / "fbx-journal" / "tests"
LINES = TESTS / "record_lines.json"
LINES_FORMAT_2 = TESTS / "record_lines_format2.json"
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


CONFIRMED = {"refused": 0, "taken": 0}


def market(**changes):
    def change(record):
        record["body"]["markets"]["BTC-USDT"].update(changes)
    return change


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
    r = subprocess.run([sys.executable, "-I", str(CHECK), str(path_1), str(path_2)], capture_output=True, text=True)
    if "Traceback" in r.stderr:
        return f"the oracle crashed: {r.stderr.strip().splitlines()[-1]}"
    if r.returncode == 0:
        return "taken"
    if not any(line.startswith("FAIL") and fragment in line for line in r.stdout.splitlines()):
        named = [line for line in r.stdout.splitlines() if line.startswith("FAIL")][:2]
        return f"refused, but not by the check naming {fragment!r}: {named}"
    CONFIRMED["refused"] += 1
    return None


def refused_only(path_1, path_2, fragment):
    outcome = refused(path_1, path_2, fragment)
    if outcome:
        return outcome
    r = subprocess.run([sys.executable, "-I", str(CHECK), str(path_1), str(path_2)], capture_output=True, text=True)
    others = [line for line in r.stdout.splitlines() if line.startswith("FAIL") and fragment not in line]
    return f"refused by other checks too: {others[:2]}" if others else None


def main():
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
    fails = 0
    for problem in ed25519_problems() + carried_account_problems() + amount_bound_problems() + gross_flow_problems():
        fails += 1
        print(f"FAIL {problem}")
    with tempfile.TemporaryDirectory() as tmp:
        good = subprocess.run([sys.executable, "-I", str(CHECK), str(LINES), str(LINES_FORMAT_2)], capture_output=True, text=True)
        if good.returncode != 0:
            fails += 1
            print(f"FAIL the published vectors are refused: {good.stdout[-2000:]}")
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
            r = subprocess.run([sys.executable, "-I", str(CHECK), str(LINES), str(path)], capture_output=True, text=True)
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
            result = subprocess.run([sys.executable, "-I", str(CHECK), str(LINES), str(path)], capture_output=True, text=True)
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
    if fails:
        sys.exit(f"{fails} failed")
    print(f"PASS: RFC 8032's test vectors 1 and 2 sign and verify; the journal line oracle takes the published vectors and refuses {CONFIRMED['refused']} planted journals, each by the check that names its breach, and takes {CONFIRMED['taken']} journals that bend no rule; a format-1 account whose random id starts with ff stays a user account")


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


if __name__ == "__main__":
    main()
