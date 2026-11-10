import hashlib
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ed25519_rfc8032

TESTS = Path(__file__).resolve().parent.parent / "crates" / "fbx-journal" / "tests"
LINES = TESTS / "record_lines.json"
LINES_FORMAT_2 = TESTS / "record_lines_format2.json"
VECTORS = TESTS / "seal_commitment.json"
COMMITMENTS = {v["commitment"] for v in json.loads(VECTORS.read_text())}
LIMIT = 2**53 - 1
AMOUNT = 2**64 - 1


def canonical(record):
    return json.dumps(record, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def numbers(value):
    if isinstance(value, bool) or value is None or isinstance(value, str):
        return
    if isinstance(value, int):
        yield value
    elif isinstance(value, dict):
        for v in value.values():
            yield from numbers(v)
    elif isinstance(value, list):
        for v in value:
            yield from numbers(v)
    else:
        raise TypeError(f"not allowed in a record: {value!r}")


BOOK_KINDS = {
    "seal", "seal_skipped", "order_accepted", "order_rejected", "order_cancelled", "order_modified",
    "order_replaced", "order_expired", "request_queued", "request_refused", "outcome", "fill", "fee_released",
}
CUSTODY_KINDS = {
    "format_upgrade", "deposit_address", "house_address", "house_funded", "foreign_received", "deposit_credited",
    "deposit_suspense", "deposit_removed", "suspense_credited", "withdrawal_requested", "withdrawal_cancelled",
    "withdrawal_prepared", "withdrawal_sent", "withdrawal_broadcast", "withdrawal_completed", "withdrawal_reopened",
    "withdrawal_paid_twice", "withdrawal_paid_twice_reversed", "withdrawal_failed", "withdrawal_failure_reversed",
    "house_adjusted", "custody_cursor", "reconciliation", "segment_confirmed",
}
NO_BOOK = {"launch", "clock_sample", "region_loss_recovery", "account_opened", "faucet_credit", "cancel_all", "rotation", "snapshot"} | CUSTODY_KINDS
LISTING = {
    "base": "BTC",
    "book": "BTC-USDT",
    "exercise_style": None,
    "expiry": None,
    "instrument_id": None,
    "lot": 10000,
    "max_lots": 10000000,
    "option_type": None,
    "product": "spot",
    "quote": "USDT",
    "rule_version": 1,
    "settlement": "USDT",
    "settlement_style": None,
    "strike": None,
    "tick": 10000,
}
ASSETS_1 = [{"asset": "BTC", "scale": 8}, {"asset": "USDT", "scale": 6}]
ASSETS_2 = [{"asset": "BTC", "scale": 8}, {"asset": "ETH", "scale": 18}, {"asset": "TRX", "scale": 6}, {"asset": "USDT", "scale": 6}]
USER_ASSETS = {"BTC", "USDT"}
GAS_ASSETS = {"ETH", "TRX"}
RAIL_IDS = {
    "BTC/bitcoin-testnet4", "USDT/tron-nile", "TRX/tron-nile", "USDT/ethereum-sepolia", "ETH/ethereum-sepolia",
    "BTC/bitcoin-regtest", "USDT/ethereum-anvil", "ETH/ethereum-anvil", "USDT/tron-tre", "TRX/tron-tre",
}
MINIMUM = {"BTC": "10000", "USDT": "1000000", "ETH": "0", "TRX": "0"}

DECIMAL = re.compile(r"0|[1-9][0-9]*")
NETWORK = re.compile(r"[a-z0-9]+(-[a-z0-9]+)*")
ADDRESS = re.compile(r"[A-Za-z0-9]{20,128}")
HEX32 = re.compile(r"[0-9a-f]{32}")
HEX64 = re.compile(r"[0-9a-f]{64}")
HEX128 = re.compile(r"[0-9a-f]{128}")
TX = re.compile(r"(?:[0-9a-f]{2}){1,524288}")
SEGMENT = re.compile(r"[0-9a-f]{32}/[0-9]{20}")
TIME = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}Z")
CONTROL = re.compile(r"[\x00-\x1f\x7f-\x9f]")


def is_int(v, low, high):
    return type(v) is int and low <= v <= high


def is_decimal(v):
    return isinstance(v, str) and DECIMAL.fullmatch(v) is not None and int(v) <= AMOUNT


def is_signed(v):
    if isinstance(v, str) and v.startswith("-"):
        return is_decimal(v[1:]) and v[1:] != "0"
    return is_decimal(v)


def signed_value(v):
    return -int(v[1:]) if v.startswith("-") else int(v)


def is_text(v):
    return isinstance(v, str) and 1 <= len(v) <= 1024 and CONTROL.search(v) is None


def is_block(v):
    return isinstance(v, dict) and set(v) == {"hash", "height"} and isinstance(v["hash"], str) and HEX64.fullmatch(v["hash"]) is not None and is_int(v["height"], 0, LIMIT)


def is_position(v):
    return isinstance(v, dict) and set(v) == {"gen", "seq"} and isinstance(v["gen"], str) and HEX32.fullmatch(v["gen"]) is not None and is_int(v["seq"], 1, LIMIT)


def is_address(v):
    return isinstance(v, str) and ADDRESS.fullmatch(v) is not None


def is_operator_key(v):
    return isinstance(v, str) and HEX64.fullmatch(v) is not None


def is_operator_keys(v):
    return isinstance(v, list) and len(v) == 2 and all(is_operator_key(k) for k in v) and v[0] < v[1]


def ledger_id(role, asset):
    return "ff" + role + asset.encode().hex().rjust(28, "0")


LEDGERS = {ledger_id(role, a["asset"]): (role, a["asset"]) for role in ("01", "02") for a in ASSETS_2}


def network_of(rail):
    return rail.split("/", 1)[1]


def asset_of(rail):
    return rail.split("/", 1)[0]


def rails_problems(rails):
    if not isinstance(rails, list):
        return ["rails is not an array"]
    found = []
    names = []
    tokens = {}
    for r in rails:
        if not (isinstance(r, dict) and set(r) == {"minimum", "rail", "token"}):
            found.append(f"rail entry {r!r} does not have exactly minimum, rail and token")
            continue
        rail = r["rail"]
        names.append(rail)
        if rail not in RAIL_IDS or not NETWORK.fullmatch(network_of(rail)) or len(network_of(rail)) > 40:
            found.append(f"rail {rail!r} is not one of format 2's")
            continue
        if r["minimum"] != MINIMUM[asset_of(rail)]:
            found.append(f"rail {rail} has minimum {r['minimum']!r}, not {MINIMUM[asset_of(rail)]!r}")
        if asset_of(rail) == "USDT":
            if not is_address(r["token"]):
                found.append(f"rail {rail} has no token contract address")
            elif tokens.setdefault((network_of(rail), r["token"]), rail) != rail:
                found.append(f"rails {tokens[(network_of(rail), r['token'])]} and {rail} share a token on one network")
        elif r["token"] is not None:
            found.append(f"rail {rail} names a token, but its asset is the network's own coin")
    if names != sorted(names) or len(set(names)) != len(names):
        found.append("rails are not by rail, once each")
    return found


class Generation:
    def __init__(self, fmt, rails, operators):
        self.fmt = fmt
        self.rails = {r["rail"]: r for r in rails or []}
        self.operators = operators or []


def identity_problems(v, rail):
    if not (isinstance(v, dict) and set(v) == {"amount", "k", "network", "to", "token", "txid"}):
        return ["identity does not have exactly amount, k, network, to, token, txid"]
    found = []
    if not is_decimal(v["amount"]):
        found.append("identity amount is not a decimal string")
    if not is_int(v["k"], 0, LIMIT):
        found.append("identity k is not 0 to 2^53 - 1")
    if not (isinstance(v["network"], str) and NETWORK.fullmatch(v["network"])) or (rail and v["network"] != network_of(rail)):
        found.append("identity network is not its rail's")
    if not is_address(v["to"]):
        found.append("identity to is not an address")
    if v["token"] is not None and not is_address(v["token"]):
        found.append("identity token is not an address or null")
    if not (isinstance(v["txid"], str) and HEX64.fullmatch(v["txid"])):
        found.append("identity txid is not 64 hex")
    return found


ID = lambda v: is_int(v, 1, LIMIT)
SCHEMAS = {
    "deposit_address": {"address": is_address, "rail": None},
    "house_address": {"address": is_address, "asset": None, "rail": None},
    "house_funded": {"asset": None, "block": is_block, "identity": None, "occurrence": ID, "rail": None},
    "foreign_received": {"block": is_block, "identity": None, "occurrence": ID, "rail": None},
    "deposit_credited": {"block": is_block, "identity": None, "occurrence": ID, "rail": None},
    "deposit_suspense": {"asset": None, "block": is_block, "identity": None, "occurrence": ID, "rail": None, "reason": lambda v: v in ("below_minimum", "unassigned_address", "wrong_asset")},
    "deposit_removed": {"identity": None, "occurrence": ID},
    "suspense_credited": {"evidence": is_text, "identity": None, "occurrence": ID, "operator": is_operator_key},
    "withdrawal_requested": {"amount": is_decimal, "client_id": lambda v: is_int(v, 0, LIMIT), "fee": lambda v: v == "0", "rail": None, "to": is_address},
    "withdrawal_cancelled": {"id": ID},
    "withdrawal_prepared": {
        "attempt": ID, "change": lambda v: v is None or is_int(v, 0, LIMIT), "expiry": lambda v: v is None or (isinstance(v, str) and TIME.fullmatch(v) is not None),
        "id": ID, "kind": lambda v: v in ("send", "bump", "cancel"), "network_fee": is_decimal,
        "tx": lambda v: isinstance(v, str) and TX.fullmatch(v) is not None, "txid": lambda v: isinstance(v, str) and HEX64.fullmatch(v) is not None,
    },
    "withdrawal_sent": {"attempt": ID, "id": ID, "txid": lambda v: isinstance(v, str) and HEX64.fullmatch(v) is not None},
    "withdrawal_broadcast": {"attempt": ID, "id": ID, "reason": lambda v: v is None or is_text(v), "result": lambda v: v in ("broadcast", "refused", "unknown")},
    "withdrawal_completed": {"attempt": ID, "block": is_block, "id": ID, "network_fee": is_decimal, "occurrence": ID, "txid": lambda v: isinstance(v, str) and HEX64.fullmatch(v) is not None},
    "withdrawal_reopened": {"attempt": ID, "id": ID, "occurrence": ID},
    "withdrawal_paid_twice": {"amount": is_decimal, "attempt": ID, "block": is_block, "id": ID, "network_fee": is_decimal, "occurrence": ID, "txid": lambda v: isinstance(v, str) and HEX64.fullmatch(v) is not None},
    "withdrawal_paid_twice_reversed": {"attempt": ID, "id": ID, "occurrence": ID},
    "withdrawal_failed": {"id": ID, "network_fee": is_decimal, "occurrence": ID, "proof": None},
    "withdrawal_failure_reversed": {"id": ID, "occurrence": ID},
    "house_adjusted": {"amount": is_signed, "asset": None, "evidence": is_text, "nonce": lambda v: isinstance(v, str) and HEX32.fullmatch(v) is not None, "operators": None, "reason": lambda v: v in ("loss", "gain", "seed")},
    "custody_cursor": {"feed": lambda v: v == "deposits", "position": is_block, "rail": None},
    "reconciliation": {
        "asset": None, "cut": is_position, "difference": is_signed, "final_unjournaled_in": None, "final_unjournaled_out": None,
        "foreign": None, "heights": None, "holdings": is_decimal, "owed": is_decimal,
    },
    "segment_confirmed": {"clock_error_ns": lambda v: is_int(v, 0, LIMIT), "last": is_position, "segment": lambda v: isinstance(v, str) and SEGMENT.fullmatch(v) is not None},
}
NULL_ACCOUNT = {"format_upgrade", "foreign_received", "custody_cursor", "reconciliation", "segment_confirmed"}
HOUSE_ACCOUNT = {"house_address", "house_funded", "house_adjusted"}


def proof_problems(proof):
    if not (isinstance(proof, list) and proof):
        return ["proof is not a non-empty array"]
    attempts = []
    for entry in proof:
        if not (isinstance(entry, dict) and set(entry) == {"attempt", "spenders"} and ID(entry["attempt"])):
            return [f"proof entry {entry!r} is not an attempt and its spenders"]
        attempts.append(entry["attempt"])
        spenders = entry["spenders"]
        if not (isinstance(spenders, list) and spenders):
            return [f"proof entry for attempt {entry['attempt']} has no spenders"]
        txids = []
        for s in spenders:
            if not (isinstance(s, dict) and set(s) == {"block", "txid"} and is_block(s["block"]) and isinstance(s["txid"], str) and HEX64.fullmatch(s["txid"])):
                return [f"spender {s!r} is not a block and a txid"]
            txids.append(s["txid"])
        if txids != sorted(set(txids)):
            return ["spenders are not by txid rising, once each"]
    if attempts != sorted(set(attempts)):
        return ["proof is not by attempt rising, once each"]
    return []


class Journal:
    def __init__(self, name):
        self.name = name
        self.hashes = {}
        self.records = {}
        self.generations = {}
        self.launches = {}
        self.confirmed_last = None
        self.outcomes = []

    def generation(self, record):
        return self.generations.get(record["gen"])


def custody_checks(j, record, gen):
    kind, body, account = record["kind"], record["body"], record["account"]
    checks = {}
    schema = SCHEMAS[kind]
    checks[f"{kind} has exactly its fields (record format 2, section 4)"] = isinstance(body, dict) and set(body) == set(schema)
    if not checks[f"{kind} has exactly its fields (record format 2, section 4)"]:
        return checks
    for field, ok in schema.items():
        if ok is not None:
            checks[f"{kind}.{field} has its type and grammar"] = bool(ok(body[field]))
    rail = body.get("rail")
    if "rail" in body:
        checks[f"{kind}.rail is one of the generation's rails (section 4)"] = rail in gen.rails
        rail = rail if rail in gen.rails else None
    if "identity" in body:
        problems = identity_problems(body["identity"], rail)
        checks[f"{kind}.identity has its fields and its network is the rail's ({'; '.join(problems) or 'ok'})"] = not problems
    if "asset" in body and kind != "reconciliation":
        checks[f"{kind}.asset is one of format 2's assets"] = body["asset"] in {a["asset"] for a in ASSETS_2}
    if kind in NULL_ACCOUNT:
        checks[f"{kind}'s account is null"] = account is None
    elif kind in HOUSE_ACCOUNT:
        checks[f"{kind}'s account is the house of its asset (section 3)"] = account == ledger_id("01", body["asset"])
    elif kind == "deposit_suspense":
        checks["deposit_suspense's account is the suspense of its asset (section 3)"] = account == ledger_id("02", body["asset"])
    elif kind == "deposit_removed":
        checks["deposit_removed's account is a user, a ledger or null"] = account is None or isinstance(account, str)
    else:
        checks[f"{kind}'s account is a user, not a ledger"] = isinstance(account, str) and not account.startswith("ff")
    if kind in ("house_address", "house_funded") and rail:
        checks[f"{kind}.asset is its rail's asset"] = body["asset"] == asset_of(rail)
    if kind in ("deposit_address", "withdrawal_requested") and rail:
        checks[f"{kind} is on a user asset's rail, not a gas asset's"] = asset_of(rail) in USER_ASSETS
    if kind in ("deposit_credited", "house_funded") and rail:
        checks[f"{kind}'s token is its rail's token"] = body["identity"].get("token") == gen.rails[rail]["token"]
    if kind == "deposit_suspense" and rail:
        token = body["identity"].get("token")
        if body["reason"] == "wrong_asset":
            others = [r for r in gen.rails.values() if network_of(r["rail"]) == network_of(rail) and r["rail"] != rail and r["token"] == token]
            checks["a wrong_asset entry's token is another rail's on the network, and its asset that rail's"] = len(others) == 1 and body["asset"] == asset_of(others[0]["rail"])
        else:
            checks["deposit_suspense's token is its rail's token and its asset the rail's"] = token == gen.rails[rail]["token"] and body["asset"] == asset_of(rail)
    if kind == "foreign_received" and rail:
        token = body["identity"].get("token")
        checks["a foreign entry's token is none of the network's rails'"] = all(r["token"] != token for r in gen.rails.values() if network_of(r["rail"]) == network_of(rail))
    if kind == "withdrawal_broadcast":
        checks["a broadcast reason is text only with refused"] = (body["reason"] is None) or body["result"] == "refused"
    if kind == "withdrawal_failed":
        problems = proof_problems(body["proof"])
        checks[f"withdrawal_failed.proof is by attempt with spenders ({'; '.join(problems) or 'ok'})"] = not problems
    if kind == "house_adjusted":
        sigs = body["operators"]
        shape = isinstance(sigs, list) and len(sigs) == 2 and all(isinstance(s, dict) and set(s) == {"operator", "signature"} and is_operator_key(s["operator"]) and isinstance(s["signature"], str) and HEX128.fullmatch(s["signature"]) for s in sigs)
        checks["house_adjusted carries two operator signatures by operator rising (section 4)"] = shape and sigs[0]["operator"] < sigs[1]["operator"]
        if shape:
            checks["both of the generation's operator keys sign"] = sorted(s["operator"] for s in sigs) == gen.operators
            unsigned = {k: v for k, v in body.items() if k != "operators"}
            message = b"fbx-house-adjusted-v1" + canonical(unsigned).encode()
            checks["each house_adjusted signature verifies against its operator key (Ed25519, RFC 8032)"] = all(
                ed25519_rfc8032.verify(bytes.fromhex(s["operator"]), message, bytes.fromhex(s["signature"])) for s in sigs
            )
        amount = signed_value(body["amount"]) if is_signed(body["amount"]) else 0
        checks["loss is negative, gain positive, seed only without rails"] = (
            (body["reason"] == "loss" and amount < 0) or (body["reason"] == "gain" and amount > 0) or (body["reason"] == "seed" and amount > 0 and not gen.rails)
        )
    if kind == "reconciliation":
        ins, outs, foreign, heights = body["final_unjournaled_in"], body["final_unjournaled_out"], body["foreign"], body["heights"]
        id_ok = lambda xs: isinstance(xs, list) and all(not identity_problems(x, None) for x in xs) and [canonical(x) for x in xs] == sorted(canonical(x) for x in xs)
        checks["final_unjournaled_in and foreign are identities in canonical order"] = id_ok(ins) and id_ok(foreign)
        out_ok = isinstance(outs, list) and all(isinstance(o, dict) and set(o) == {"amount", "attempt", "id"} and is_decimal(o["amount"]) and ID(o["attempt"]) and ID(o["id"]) for o in outs)
        checks["final_unjournaled_out entries are amount, attempt and id, by id then attempt"] = out_ok and [(o["id"], o["attempt"]) for o in outs] == sorted({(o["id"], o["attempt"]) for o in outs})
        rails_of_asset = sorted(r for r in gen.rails if asset_of(r) == body["asset"])
        heights_ok = isinstance(heights, list) and all(isinstance(x, dict) and set(x) == {"block", "rail"} and is_block(x["block"]) for x in heights)
        checks["heights names every rail of the asset once, by rail"] = heights_ok and [x["rail"] for x in heights] == rails_of_asset
        checks["reconciliation's cut is strictly before it"] = is_position(body["cut"]) and body["cut"]["seq"] < record["seq"]
        if out_ok and checks["final_unjournaled_in and foreign are identities in canonical order"] and all(is_decimal(body[k]) for k in ("holdings", "owed")) and is_signed(body["difference"]):
            total = int(body["holdings"]) + sum(int(o["amount"]) for o in outs) - sum(int(x["amount"]) for x in ins) - int(body["owed"])
            checks["holdings + out - in - owed = difference (section 4)"] = total == signed_value(body["difference"])
    if kind == "segment_confirmed" and checks.get("segment_confirmed.segment has its type and grammar") and checks.get("segment_confirmed.last has its type and grammar"):
        key_gen, first = body["segment"].split("/")
        first, last = int(first), body["last"]
        in_range = [j.records.get((key_gen, s)) for s in range(first, last["seq"] + 1)]
        checks["the segment's last is in the key's generation, a format-2 one"] = last["gen"] == key_gen and j.generations.get(key_gen, Generation(1, [], [])).fmt == 2
        checks["the range runs from the key's first record to last, every record of it before the confirmation"] = (
            first <= last["seq"] < record["seq"] and all(r is not None and r["gen"] == key_gen for r in in_range)
        )
        checks["the range holds an outcome"] = any(r is not None and r["kind"] == "outcome" for r in in_range)
        previous = j.confirmed_last
        checks["the key's first record is past the previous confirmation's last"] = previous is None or first > previous
        pending = [o for o in j.outcomes if previous is None or o > previous]
        checks["the oldest unconfirmed outcome of a format-2 generation is in this segment"] = not pending or first <= pending[0] <= last["seq"]
        if checks["the range runs from the key's first record to last, every record of it before the confirmation"]:
            j.confirmed_last = last["seq"]
    return checks


def balance_checks(record, fmt):
    body, account = record["body"], record["account"]
    checks = {}
    if fmt == 1:
        checks["a balance names its asset by id and its book or null (sections 3 and 6)"] = body["asset"] in ("BTC", "USDT") and body["book"] in (None, "BTC-USDT")
        if body["asset"] == "BTC":
            checks["a BTC balance is whole lots of 10,000 satoshis"] = all(int(body[k]) % 10000 == 0 for k in ("available", "reserved"))
        return checks
    fields = set(body) == {"asset", "available", "book", "held", "reserved"}
    checks["a format-2 balance has asset, available, book, held and reserved (record format 2, section 2)"] = fields
    if not fields:
        return checks
    checks["available is a signed decimal string, held and reserved decimal strings"] = is_signed(body["available"]) and is_decimal(body["held"]) and is_decimal(body["reserved"])
    checks["a balance names one of format 2's assets and its book or null"] = body["asset"] in {a["asset"] for a in ASSETS_2} and body["book"] in (None, "BTC-USDT")
    if body["asset"] == "BTC" and is_decimal(body["reserved"]):
        checks["a BTC reserve is whole lots of 10,000 satoshis (format 2 lifts the rule for available and held only)"] = int(body["reserved"]) % 10000 == 0
    if isinstance(account, str) and account.startswith("ff"):
        role = LEDGERS.get(account)
        checks["a ledger id is ff, a role and the asset id's hex (section 3)"] = role is not None and role[1] == body["asset"]
        checks["a ledger balance has no book, nothing held or reserved"] = body["book"] is None and body["held"] == "0" and body["reserved"] == "0"
        if role and role[0] == "02" and is_signed(body["available"]):
            checks["a suspense account never goes below zero"] = signed_value(body["available"]) >= 0
    else:
        checks["a user balance names a user asset, not a gas asset"] = body["asset"] in USER_ASSETS
    return checks


def journal_checks(j, i, record, item):
    gen = j.generation(record)
    checks = {
        "canonical form": canonical(record) == item["line"],
        "hash": hashlib.sha256(item["line"].encode()).hexdigest() == item["hash"],
        "integers within 2^53": all(abs(n) <= LIMIT for n in numbers(record)),
        "fields": set(record) == {"account", "body", "fmt", "gen", "kind", "prev", "seq", "time"},
        "record format 1 or 2": type(record.get("fmt")) is int and record.get("fmt") in (1, 2),
        "the record's time has the record grammar": isinstance(record.get("time"), str) and TIME.fullmatch(record["time"]) is not None,
    }
    kind, body = record["kind"], record["body"]
    starts = kind in ("launch", "format_upgrade") or (kind == "region_loss_recovery")
    if starts:
        if kind == "launch":
            gen = Generation(record["fmt"], body.get("rails"), body.get("operators"))
        elif kind == "format_upgrade":
            gen = Generation(record["fmt"], body.get("rails"), body.get("operators"))
        else:
            parent = j.generations.get(body.get("parent_gen"))
            gen = Generation(record["fmt"], list(parent.rails.values()) if parent else [], parent.operators if parent else [])
            checks["a recovery keeps its parent's format (record format 2, section 1)"] = parent is not None and parent.fmt == record["fmt"]
        checks["a generation starts once"] = record["gen"] not in j.generations
        j.generations.setdefault(record["gen"], gen)
    if gen is None:
        checks["the record belongs to a generation the journal started"] = False
        return checks
    checks["the record's fmt is its generation's first record's (record format 2, section 1)"] = record["fmt"] == gen.fmt
    fmt = gen.fmt
    if kind == "launch":
        if fmt == 1:
            checks["the launch lists format 1's assets (record format 1, section 3)"] = body == {"assets": ASSETS_1, "rule_version": 1}
        else:
            checks["a format-2 launch has assets, operators, rails and rule_version (record format 2, section 2)"] = set(body) == {"assets", "operators", "rails", "rule_version"}
            checks["a format-2 launch lists format 2's four assets and rule version 1"] = body.get("assets") == ASSETS_2 and body.get("rule_version") == 1
            problems = rails_problems(body.get("rails"))
            checks[f"a format-2 launch's rails are format 2's ({'; '.join(problems) or 'ok'})"] = not problems
            checks["a format-2 launch carries two operator keys, 64 hex, sorted, distinct"] = is_operator_keys(body.get("operators"))
    if kind == "format_upgrade":
        parent = j.generations.get(body.get("parent_gen"))
        checks["format_upgrade has exactly its fields (record format 2, section 4)"] = set(body) == {"assets", "from_format", "operators", "parent_gen", "parent_hash", "parent_seq", "rails", "rule_version"}
        checks["format_upgrade is a format-2 record"] = fmt == 2
        checks["format_upgrade chains from the tail of its parent"] = record["prev"] == body.get("parent_hash") == j.hashes.get((body.get("parent_gen"), body.get("parent_seq"))) and (body.get("parent_gen"), body.get("parent_seq")) == j.tail
        checks["format_upgrade continues its parent's numbers"] = record["seq"] == body.get("parent_seq", -1) + 1
        checks["from_format is its parent's format and below its own"] = parent is not None and body.get("from_format") == parent.fmt and body.get("from_format") < record["fmt"]
        checks["format_upgrade lists format 2's four assets and rule version 1"] = body.get("assets") == ASSETS_2 and body.get("rule_version") == 1
        problems = rails_problems(body.get("rails"))
        checks[f"format_upgrade's rails are format 2's ({'; '.join(problems) or 'ok'})"] = not problems
        checks["format_upgrade carries two operator keys, 64 hex, sorted, distinct"] = is_operator_keys(body.get("operators"))
    if kind == "book_listed":
        checks["the listing has exactly section 5's values"] = body == LISTING
        checks["the listing comes right after the launch"] = record["seq"] == 2 and j.launches.get(record["gen"]) == 1
    if kind == "launch":
        j.launches[record["gen"]] = record["seq"]
    if kind == "outcome":
        e = body.get("clock_error_ns")
        checks["an outcome carries its clock's error, 0 to 2^53 - 1 (Records 7)"] = type(e) is int and 0 <= e <= LIMIT
        if fmt == 2:
            j.outcomes.append(record["seq"])
    if kind == "faucet_credit":
        checks["the faucet credits 0.1 BTC in satoshis and 10,000 USDT (record format 1, section 6)"] = body["credits"] == [
            {"amount": "10000000", "asset": "BTC"},
            {"amount": "10000000000", "asset": "USDT"},
        ]
    if kind == "seal":
        checks["a seal's commitment is one of the published fbx-seal-v3 vectors' C (record format 1, section 7)"] = body["commitment"] in COMMITMENTS
    if kind in BOOK_KINDS:
        checks["a record about the book names it (record format 1, section 4)"] = body.get("book") == "BTC-USDT"
    if kind == "order_rejected" and body.get("reason") == "frozen":
        checks["the reject name frozen exists only in format 2 (record format 2, section 2)"] = fmt == 2
    if kind == "balance":
        checks.update(balance_checks(record, fmt))
    if kind == "account_opened":
        checks["an account id never starts with ff, the ledgers' prefix (section 3)"] = not record["account"].startswith("ff")
    if kind in NO_BOOK:
        checks["a record about no book has no book field"] = "book" not in body
    if kind in CUSTODY_KINDS:
        checks[f"{kind} exists only in format 2"] = fmt == 2
        if kind != "format_upgrade" and fmt == 2:
            checks.update(custody_checks(j, record, gen))
    if kind == "snapshot":
        checks["a snapshot names encoding 1, 2 or 3 and covers the record before it (record format 1, sections 2 and 8)"] = (
            body["format"] in (1, 2, 3) and (body["covers_gen"], body["covers_seq"]) == (record["gen"], record["seq"] - 1)
        )
    if kind == "region_loss_recovery":
        checks["recovery chains from its parent"] = record["prev"] == body["parent_hash"] == j.hashes.get((body["parent_gen"], body["parent_seq"]))
        checks["recovery continues the parent's numbers"] = record["seq"] == body["parent_seq"] + 1
    elif kind == "format_upgrade":
        pass
    elif record["seq"] > 1:
        checks["chains from the record before"] = record["prev"] == j.hashes.get((record["gen"], record["seq"] - 1))
    else:
        checks["launch has a zero prev"] = record["prev"] == "0" * 64
    return checks


def run(journal, items):
    fails = 0
    journal.tail = None
    for i, item in enumerate(items):
        record = json.loads(item["line"])
        checks = journal_checks(journal, i, record, item)
        journal.hashes[(record["gen"], record["seq"])] = item["hash"]
        journal.records[(record["gen"], record["seq"])] = record
        journal.tail = (record["gen"], record["seq"])
        for name, ok in checks.items():
            fails += not ok
            print(f"{'PASS' if ok else 'FAIL'} {journal.name} line {i + 1} ({record['kind']}): {name}")
    return fails


def main():
    lines, lines_2 = (Path(sys.argv[1]), Path(sys.argv[2])) if len(sys.argv) == 3 else (LINES, LINES_FORMAT_2)
    fails = run(Journal("format 1"), json.loads(lines.read_text()))
    doc = json.loads(lines_2.read_text())
    keys = sorted(ed25519_rfc8032.secret_to_public(bytes.fromhex(s)).hex() for s in doc["operator_secrets"])
    for n, journal in enumerate(doc["journals"], 2):
        first = json.loads(journal["lines"][0]["line"])
        named = first["body"].get("operators") or json.loads(journal["lines"][2]["line"])["body"].get("operators")
        ok = named == keys
        fails += not ok
        print(f"{'PASS' if ok else 'FAIL'} journal {n}: its operator keys are the file's two test keys")
        fails += run(Journal(f"journal {n}"), journal["lines"])
    if fails:
        sys.exit(f"{fails} failed")


if __name__ == "__main__":
    main()
