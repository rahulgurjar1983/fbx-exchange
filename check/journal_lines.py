import copy
import datetime
import hashlib
import json
import ipaddress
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
AMOUNT = 2**126
ADMIT = 2**125
HARD_MAXIMUM = {"BTC": 21_000_000 * 10**8, "ETH": 10**9 * 10**18, "TRX": 10**12 * 10**6, "USDT": 10**12 * 10**6}
IDENTITY_AMOUNT = 2**256 - 1
LOT = 10000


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
    "format_upgrade", "deposit_address", "house_address", "house_funded", "foreign_received", "deposit_quarantined", "deposit_credited",
    "deposit_suspense", "deposit_removed", "suspense_credited", "withdrawal_requested", "withdrawal_cancelled",
    "withdrawal_prepared", "withdrawal_sent", "withdrawal_broadcast", "withdrawal_completed", "withdrawal_reopened",
    "withdrawal_paid_twice", "withdrawal_paid_twice_reversed", "withdrawal_failed", "withdrawal_failure_reversed",
    "house_adjusted", "limits_changed", "custody_cursor", "reconciliation", "segment_confirmed",
}
KEY_KINDS = {"key_created", "key_scopes_changed", "key_revoked"}
NO_BOOK = KEY_KINDS | {"launch", "clock_sample", "region_loss_recovery", "account_opened", "faucet_credit", "cancel_all", "rotation", "snapshot"} | CUSTODY_KINDS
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
MARKET_KEYS = {"max_lots", "max_open", "max_price", "max_value", "min_price"}
MARKET_REASONS = ("too_large", "price_range", "value_too_large")
ASSETS_2 = [{"asset": "BTC", "scale": 8}, {"asset": "ETH", "scale": 18}, {"asset": "TRX", "scale": 6}, {"asset": "USDT", "scale": 6}]
ASSET_IDS = [a["asset"] for a in ASSETS_2]
USER_ASSETS = {"BTC", "USDT"}
RAIL_IDS = {
    "BTC/bitcoin-testnet4", "USDT/tron-nile", "TRX/tron-nile", "USDT/ethereum-sepolia", "ETH/ethereum-sepolia",
    "BTC/bitcoin-regtest", "USDT/ethereum-anvil", "ETH/ethereum-anvil", "USDT/tron-tre", "TRX/tron-tre",
}
MINIMUM = {"BTC": "10000", "USDT": "1000000", "ETH": "0", "TRX": "0"}
FEE_COIN = {"bitcoin": "BTC", "ethereum": "ETH", "tron": "TRX"}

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


def is_str(v, pattern):
    return isinstance(v, str) and pattern.fullmatch(v) is not None


def is_decimal(v):
    return is_str(v, DECIMAL) and int(v) <= AMOUNT


def is_signed(v):
    if isinstance(v, str) and v.startswith("-"):
        return is_decimal(v[1:]) and v[1:] != "0"
    return is_decimal(v)


def signed_value(v):
    return -int(v[1:]) if v.startswith("-") else int(v)


def is_text(v):
    return isinstance(v, str) and 1 <= len(v) <= 1024 and CONTROL.search(v) is None


def is_block(v):
    return isinstance(v, dict) and set(v) == {"hash", "height"} and is_str(v["hash"], HEX64) and is_int(v["height"], 0, LIMIT)


def is_position(v):
    return isinstance(v, dict) and set(v) == {"gen", "seq"} and is_str(v["gen"], HEX32) and is_int(v["seq"], 1, LIMIT)


def is_address(v):
    return is_str(v, ADDRESS)


def is_operator_key(v):
    return is_str(v, HEX64)


def is_point(v):
    return is_operator_key(v) and ed25519_rfc8032.point_decompress(bytes.fromhex(v)) is not None


def is_operator_keys(v):
    return isinstance(v, list) and len(v) == 2 and all(is_operator_key(k) for k in v) and v[0] < v[1]


def is_rail_id(v):
    return isinstance(v, str) and v in RAIL_IDS


def ledger_id(role, asset):
    return "ff" + role + asset.encode().hex().rjust(28, "0")


LEDGERS = {ledger_id(role, a): (role, a) for role in ("01", "02", "03") for a in ASSET_IDS}


def network_of(rail):
    return rail.split("/", 1)[1]


def asset_of(rail):
    return rail.split("/", 1)[0]


def fee_coin(rail):
    return FEE_COIN[network_of(rail).split("-", 1)[0]]


def day_of(time):
    return (datetime.date.fromisoformat(time[:10]) - datetime.date(1970, 1, 1)).days


def rails_problems(rails):
    if not isinstance(rails, list):
        return ["rails is not an array"]
    found = []
    names = []
    tokens = {}
    for r in rails:
        if not (isinstance(r, dict) and set(r) == {"minimum", "rail", "token"} and isinstance(r["rail"], str)):
            found.append(f"rail entry {r!r} does not have exactly minimum, rail and token")
            continue
        rail = r["rail"]
        names.append(rail)
        if rail not in RAIL_IDS or len(network_of(rail)) > 40:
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


def limits_shape(v):
    return (
        isinstance(v, dict) and set(v) == set(ASSET_IDS)
        and all(isinstance(e, dict) and set(e) == {"ceiling", "day", "exchange_day", "net"} and is_decimal(e["ceiling"]) and all(e[k] is None or is_decimal(e[k]) for k in ("day", "exchange_day", "net")) for e in v.values())
    )


def limits_problems(limits, rails):
    if not limits_shape(limits):
        return ["the map is not each of the four assets with exactly a decimal ceiling and a decimal or null day, exchange_day and net"]
    found = []
    for asset, e in sorted(limits.items()):
        ceiling = int(e["ceiling"])
        minimum = max([int(r["minimum"]) for r in rails if isinstance(r, dict) and r.get("rail", "").split("/")[0] == asset] or [0])
        if not 1 <= ceiling <= HARD_MAXIMUM[asset] or ceiling < minimum:
            found.append(f"{asset}'s ceiling {ceiling} is not from 1 and its rails' minimum {minimum} to its hard maximum")
        user = asset in ("BTC", "USDT")
        if user and (e["day"] is None or int(e["day"]) > ceiling):
            found.append(f"{asset}'s day is not at most its ceiling")
        if not user and e["day"] is not None:
            found.append(f"{asset} is a gas asset with a day")
        for cap in ("exchange_day", "net"):
            if (not user and e[cap] is not None) or (e[cap] is not None and int(e[cap]) > HARD_MAXIMUM[asset]):
                found.append(f"{asset}'s {cap} is not null or at most its hard maximum for a user asset, and null for a gas asset")
    return found


def markets_problems(m):
    if not isinstance(m, dict) or set(m) != {"BTC-USDT"}:
        return ["markets is not one entry, BTC-USDT"]
    e = m["BTC-USDT"]
    if not isinstance(e, dict) or set(e) != MARKET_KEYS:
        return ["a market entry other than max_lots, max_open, max_price, max_value and min_price"]
    problems = []
    if not is_int(e["max_lots"], 1, 10_000_000):
        problems.append("max_lots outside 1 to 10,000,000")
    if not is_int(e["max_open"], 1, 200):
        problems.append("max_open outside 1 to 200")
    if not is_int(e["min_price"], 1, LIMIT) or not is_int(e["max_price"], 1, 10_000_000_000) or e["min_price"] > e["max_price"]:
        problems.append("a price range outside 1 <= min_price <= max_price <= 10,000,000,000")
    if not is_decimal(e["max_value"]) or not 1 <= int(e["max_value"]) <= 10**14:
        problems.append("max_value not a decimal string from 1 to 10^14")
    return problems


def markets_check(checks, markets):
    problems = markets_problems(markets)
    checks[f"a markets map follows section 9: BTC-USDT alone, max_lots 1 to 10,000,000, max_open 1 to 200, 1 <= min_price <= max_price <= 10,000,000,000, max_value a decimal string from 1 to 10^14 ({'; '.join(problems) or 'ok'})"] = not problems
    return not problems


def market_failure(markets, lots, price):
    m = markets["BTC-USDT"]
    if lots == 0:
        return "zero_size"
    if lots > m["max_lots"]:
        return "too_large"
    if not m["min_price"] <= price <= m["max_price"]:
        return "price_range"
    if price * lots > int(m["max_value"]):
        return "value_too_large"
    return None


def limits_check(checks, limits, rails):
    problems = limits_problems(limits, rails)
    checks[f"a limits map follows section 2: four assets, each ceiling from 1 and its rails' minimums to its hard maximum, a day at most it for BTC and USDT, null for ETH and TRX, an exchange_day and net null or at most the hard maximum, null for ETH and TRX ({'; '.join(problems) or 'ok'})"] = not problems
    return not problems


def limits_of(limits):
    number = lambda v: None if v is None else int(v)
    return {a: (int(e["ceiling"]), number(e["day"]), number(e["exchange_day"]), number(e["net"])) for a, e in limits.items()}


class Generation:
    def __init__(self, fmt, rails, operators):
        self.fmt = fmt
        self.rails = {r["rail"]: r for r in (rails if isinstance(rails, list) else []) if isinstance(r, dict) and isinstance(r.get("rail"), str)}
        self.operators = operators if isinstance(operators, list) else []


def identity_problems(v, rail):
    if not (isinstance(v, dict) and set(v) == {"amount", "k", "network", "to", "token", "txid"}):
        return ["identity does not have exactly amount, k, network, to, token, txid"]
    found = []
    if not (is_str(v["amount"], DECIMAL) and int(v["amount"]) <= IDENTITY_AMOUNT):
        found.append("identity amount is not a decimal string")
    if not is_int(v["k"], 0, LIMIT):
        found.append("identity k is not 0 to 2^53 - 1")
    if not is_str(v["network"], NETWORK) or (rail and v["network"] != network_of(rail)):
        found.append("identity network is not its rail's")
    if not is_address(v["to"]):
        found.append("identity to is not an address")
    if v["token"] is not None and not is_address(v["token"]):
        found.append("identity token is not an address or null")
    if not is_str(v["txid"], HEX64):
        found.append("identity txid is not 64 hex")
    return found


def proof_problems(proof):
    if not (isinstance(proof, list) and proof):
        return ["proof is not a non-empty array"]
    attempts = []
    for entry in proof:
        if not (isinstance(entry, dict) and set(entry) == {"attempt", "spenders"} and is_int(entry["attempt"], 1, LIMIT)):
            return [f"proof entry {entry!r} is not an attempt and its spenders"]
        attempts.append(entry["attempt"])
        spenders = entry["spenders"]
        if not (isinstance(spenders, list) and spenders):
            return [f"proof entry for attempt {entry['attempt']} has no spenders"]
        txids = []
        for s in spenders:
            if not (isinstance(s, dict) and set(s) == {"block", "txid"} and is_block(s["block"]) and is_str(s["txid"], HEX64)):
                return [f"spender {s!r} is not a block and a txid"]
            txids.append(s["txid"])
        if txids != sorted(set(txids)):
            return ["spenders are not by txid rising, once each"]
    if attempts != sorted(set(attempts)):
        return ["proof is not by attempt rising, once each"]
    return []


def signatures_shape(v):
    return (
        isinstance(v, list) and len(v) == 2
        and all(isinstance(s, dict) and set(s) == {"operator", "signature"} and is_operator_key(s["operator"]) and is_str(s["signature"], HEX128) for s in v)
        and v[0]["operator"] < v[1]["operator"]
    )


def identities(v):
    return isinstance(v, list) and all(not identity_problems(x, None) for x in v) and [canonical(x) for x in v] == sorted({canonical(x) for x in v})


def out_entries(v):
    return (
        isinstance(v, list)
        and all(isinstance(o, dict) and set(o) == {"amount", "attempt", "id"} and is_decimal(o["amount"]) and is_int(o["attempt"], 1, LIMIT) and is_int(o["id"], 1, LIMIT) for o in v)
        and [(o["id"], o["attempt"]) for o in v] == sorted({(o["id"], o["attempt"]) for o in v})
    )


def heights_shape(v):
    return (
        isinstance(v, list)
        and all(isinstance(x, dict) and set(x) == {"block", "rail"} and is_block(x["block"]) and is_rail_id(x["rail"]) for x in v)
        and [x["rail"] for x in v] == sorted({x["rail"] for x in v})
    )


ID = lambda v: is_int(v, 1, LIMIT)
HASH = lambda v: is_str(v, HEX64)
IDENTITY = lambda v: not identity_problems(v, None)
ASSET = lambda v: isinstance(v, str) and v in ASSET_IDS
SCHEMAS = {
    "deposit_address": {"address": is_address, "rail": is_rail_id},
    "house_address": {"address": is_address, "asset": ASSET, "rail": is_rail_id},
    "house_funded": {"asset": ASSET, "block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id},
    "foreign_received": {"block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id},
    "deposit_quarantined": {"asset": ASSET, "block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id, "reason": lambda v: v in ("over_ceiling", "over_flow")},
    "deposit_credited": {"block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id},
    "deposit_suspense": {"asset": ASSET, "block": is_block, "identity": IDENTITY, "occurrence": ID, "rail": is_rail_id, "reason": lambda v: v in ("over_limit", "below_minimum", "unassigned_address", "wrong_asset")},
    "deposit_removed": {"identity": IDENTITY, "occurrence": ID},
    "suspense_credited": {"evidence": is_text, "identity": IDENTITY, "occurrence": ID, "operator": is_operator_key},
    "withdrawal_requested": {"amount": is_decimal, "client_id": lambda v: is_int(v, 0, LIMIT), "fee": lambda v: v == "0", "rail": is_rail_id, "to": is_address},
    "withdrawal_cancelled": {"id": ID},
    "withdrawal_prepared": {
        "attempt": ID, "change": lambda v: v is None or is_int(v, 0, LIMIT), "expiry": lambda v: v is None or is_str(v, TIME),
        "id": ID, "kind": lambda v: v in ("send", "bump", "cancel"), "network_fee": is_decimal, "tx": lambda v: is_str(v, TX), "txid": HASH,
    },
    "withdrawal_sent": {"attempt": ID, "id": ID, "txid": HASH},
    "withdrawal_broadcast": {"attempt": ID, "id": ID, "reason": lambda v: v is None or is_text(v), "result": lambda v: v in ("broadcast", "refused", "unknown")},
    "withdrawal_completed": {"attempt": ID, "block": is_block, "id": ID, "network_fee": is_decimal, "occurrence": ID, "txid": HASH},
    "withdrawal_reopened": {"attempt": ID, "id": ID, "occurrence": ID},
    "withdrawal_paid_twice": {"amount": is_decimal, "attempt": ID, "block": is_block, "id": ID, "network_fee": is_decimal, "occurrence": ID, "txid": HASH},
    "withdrawal_paid_twice_reversed": {"attempt": ID, "id": ID, "occurrence": ID},
    "withdrawal_failed": {"id": ID, "network_fee": is_decimal, "occurrence": ID, "proof": lambda v: not proof_problems(v)},
    "withdrawal_failure_reversed": {"id": ID, "occurrence": ID},
    "house_adjusted": {"amount": is_signed, "asset": ASSET, "evidence": is_text, "nonce": lambda v: is_str(v, HEX32), "operators": signatures_shape, "reason": lambda v: v in ("loss", "gain", "seed")},
    "limits_changed": {"limits": limits_shape, "markets": lambda v: not markets_problems(v), "nonce": lambda v: is_str(v, HEX32), "operators": signatures_shape},
    "custody_cursor": {"feed": lambda v: v == "deposits", "position": is_block, "rail": is_rail_id},
    "reconciliation": {
        "asset": ASSET, "cut": is_position, "difference": is_signed, "final_unjournaled_in": identities, "final_unjournaled_out": out_entries,
        "foreign": identities, "heights": heights_shape, "holdings": is_decimal, "owed": is_signed,
    },
    "segment_confirmed": {"clock_error_ns": lambda v: is_int(v, 0, LIMIT), "last": is_position, "segment": lambda v: is_str(v, SEGMENT)},
}
NULL_ACCOUNT = {"format_upgrade", "foreign_received", "deposit_quarantined", "limits_changed", "custody_cursor", "reconciliation", "segment_confirmed"}
HOUSE_ACCOUNT = {"house_address", "house_funded", "house_adjusted"}
DISPOSITIONS = {"house_funded": "house", "foreign_received": "foreign", "deposit_quarantined": "quarantined", "deposit_credited": "credited", "deposit_suspense": "suspense"}
HOUSE_MAY_GO_NEGATIVE = {"withdrawal_completed", "withdrawal_paid_twice", "withdrawal_failed", "deposit_removed", "house_adjusted"}
USER_MAY_GO_NEGATIVE = {"deposit_removed", "withdrawal_paid_twice", "withdrawal_failure_reversed"}


class Withdrawal:
    def __init__(self, account, body):
        self.account = account
        self.rail = body["rail"]
        self.amount = int(body["amount"])
        self.fee = int(body["fee"])
        self.state = "requested"
        self.attempts = {}
        self.broadcasts = {}
        self.completions = []
        self.paid_twice = []
        self.failures = []

    def occurrences(self, attempt):
        return [c["occurrence"] for c in self.completions + self.paid_twice if c["attempt"] == attempt]

    def live(self, entries, **match):
        return [e for e in entries if e["live"] and all(e[k] == v for k, v in match.items())]


class Replay:
    def __init__(self):
        self.bal = {}
        self.users_1 = set()
        self.production_keys = {}
        self.creation_ops = set()
        self.inflow = {a: 0 for a in ASSET_IDS}
        self.outflow = {a: 0 for a in ASSET_IDS}
        self.adjusted = {a: 0 for a in ASSET_IDS}
        self.fees = {a: 0 for a in ASSET_IDS}
        self.base = {a: 0 for a in ASSET_IDS}
        self.flow = {a: 0 for a in ASSET_IDS}
        self.pending = {}
        self.pending_book = None
        self.cause = None
        self.last_key = None
        self.sums = {}
        self.keys = {}
        self.addresses = {}
        self.address_owner = {}
        self.house_addresses = set()
        self.dispositions = {}
        self.withdrawals = {}
        self.client_ids = set()
        self.daily = {}
        self.cursors = {}
        self.nonces = set()
        self.limits = {a: (HARD_MAXIMUM[a], None, None, None) for a in ASSET_IDS}
        self.version = None
        self.markets = None
        self.markets_next = None
        self.net = {a: 0 for a in ASSET_IDS}
        self.exchange_daily = {}
        self.reconciled = {}
        self.paused = set()
        self.snapshot_seq = 0
        self.expect = []
        self.chain = None

    def balance_of(self, account, asset):
        return self.bal.get((account, asset), [0, 0, 0])

    def frozen(self, account):
        return any(acct == account and v[0] < 0 for (acct, _), v in self.bal.items())

    def move(self, account, asset, available=0, held=0, reserved=0):
        if available == held == reserved == 0:
            return
        d = self.pending.setdefault((account, asset), [0, 0, 0])
        d[0] += available
        d[1] += held
        d[2] += reserved

    def total(self, asset):
        ledger = lambda acct: acct in LEDGERS and acct not in self.users_1
        user = sum(sum(v) for (acct, a), v in self.bal.items() if a == asset and not ledger(acct))
        ledgers = sum(v[0] for (acct, a), v in self.bal.items() if a == asset and ledger(acct) and LEDGERS[acct][0] in ("01", "02"))
        return user + ledgers + self.fees[asset]

    def finish(self, checks, seq):
        if self.cause is not None:
            missing = sorted(self.pending)
            checks[f"the block of {self.cause} has a balance for every account and asset it moves (section 3)"] = not missing
            for asset in ASSET_IDS:
                left = self.total(asset)
                right = self.base[asset] + self.inflow[asset] - self.outflow[asset] + self.adjusted[asset]
                checks[f"{asset}: U + S + H + F = B + I - O + J after {self.cause} (section 4)"] = left == right
        self.pending = {}
        self.cause = None
        self.last_key = None
        self.sums[seq] = {a: self.total(a) for a in ASSET_IDS}

    def format_1(self, record):
        body = record["body"]
        if record["kind"] == "account_opened" and isinstance(record["account"], str):
            self.users_1.add(record["account"])
        if record["kind"] == "balance" and isinstance(body, dict):
            self.bal[(record["account"], body["asset"])] = [int(body["available"]), 0, int(body["reserved"])]
        if record["kind"] == "fill" and isinstance(body, dict) and isinstance(body.get("fee"), int):
            self.fees["USDT"] += body["fee"]
        if record["kind"] == "snapshot":
            self.snapshot_seq = record["seq"]
        self.sums[record["seq"]] = {a: self.total(a) for a in ASSET_IDS}

    def flowed(self, checks, asset, amount, admitted):
        self.flow[asset] += abs(amount)
        if admitted:
            checks[f"a deposit or adjustment keeps {asset}'s gross flow within 2^125 (section 3)"] = self.flow[asset] <= ADMIT
        else:
            checks[f"a fact keeps {asset}'s gross flow within 2^126 (section 3)"] = self.flow[asset] <= AMOUNT

    def upgrade(self, checks, seq):
        self.base = {a: self.total(a) for a in ASSET_IDS}
        self.flow = {a: abs(self.base[a]) for a in ASSET_IDS}
        for a in ASSET_IDS:
            checks[f"the upgrade's B of {a} is within the 2^125 gross-flow cap (section 3)"] = self.flow[a] <= ADMIT
        self.sums[seq] = dict(self.base)

    def balance(self, checks, record):
        body, account = record["body"], record["account"]
        key = (account, body["asset"])
        order = (account in LEDGERS, account, body["asset"])
        checks["a balance block is by user accounts, then ledger accounts, each rising, then asset (section 3)"] = self.last_key is None or order > self.last_key
        self.last_key = order
        if LEDGERS.get(account, ("",))[0] == "03":
            checks["a fee-ledger balance is in an outcome's block (section 3, amended 2026-11-13)"] = self.cause == "outcome"
            checks["a fee-ledger balance is USDT, not negative, with held and reserved 0 and no book (section 3)"] = (
                body["asset"] == "USDT" and signed_value(body["available"]) >= 0 and body["held"] == "0" and body["reserved"] == "0" and body["book"] is None
            )
            self.bal[key] = [signed_value(body["available"]), 0, 0]
            return
        checks["a format-2 balance record is caused by the record before it, and moves what that record moves (section 4, money moves)"] = key in self.pending
        if self.cause in CUSTODY_KINDS or self.cause == "faucet_credit":
            checks["a custody record's balance block names no book (section 3)"] = body["book"] is None
        else:
            checks["a balance names its cause's book"] = body["book"] == self.pending_book
        old = self.balance_of(*key)
        delta = self.pending.pop(key, [0, 0, 0])
        new = [old[i] + delta[i] for i in range(3)]
        checks["the balance is the one before plus its cause's move"] = [signed_value(body["available"]), int(body["held"]), int(body["reserved"])] == new
        if new[0] < 0 and delta[0] < 0:
            role = LEDGERS.get(account)
            if role is None:
                checks["a user goes below zero only through a removal, a paid-twice or a failure reversal (section 3)"] = self.cause in USER_MAY_GO_NEGATIVE
            elif role[0] == "02":
                checks[f"the {body['asset']} suspense never goes below zero (section 3)"] = False
            else:
                checks[f"the {body['asset']} house goes below zero only through a send, a failure, a removal or an adjustment (section 3)"] = self.cause in HOUSE_MAY_GO_NEGATIVE
        self.bal[key] = new

    def key(self, checks, kind, key):
        seen = self.keys.setdefault(kind, set())
        checks[f"a {kind} key is once per journal (section 4)"] = key not in seen
        seen.add(key)

    def record(self, checks, record, gen):
        kind, body, account = record["kind"], record["body"], record["account"]
        self.cause = kind
        self.pending_book = body.get("book") if isinstance(body, dict) else None
        if self.expect:
            want = self.expect.pop(0)
            checks[f"a reopening of a withdrawal with a live paid-twice record writes {want[0]} next, in its transaction (section 4)"] = (
                kind == want[0] and all(body.get(k) == v for k, v in want[1].items())
            )
        method = getattr(self, "on_" + kind, None)
        if method:
            method(checks, record, body, account, gen)

    def on_chain(self, gen, seq):
        return self.chain is not None and self.chain(gen, seq) is not None

    def on_faucet_credit(self, checks, record, body, account, gen):
        for credit in body["credits"]:
            amount = int(credit["amount"])
            house = ledger_id("01", credit["asset"])
            checks[f"the {credit['asset']} house covers the faucet's credit (section 2, faucet_empty)"] = self.balance_of(house, credit["asset"])[0] >= amount
            self.move(account, credit["asset"], available=amount)
            self.move(house, credit["asset"], available=-amount)

    def markets_known(self, checks):
        checks["a version-2 batch has market limits in force (section 9)"] = self.markets is not None
        return self.markets is not None

    def within_markets(self, checks, body):
        if self.version == 2 and self.markets_known(checks):
            checks["an order or replacement of a version-2 batch is within the market limits in force (section 9)"] = market_failure(self.markets, body["lots"], body["price"]) is None

    def market_reason(self, checks, body, account):
        reason = body.get("reason")
        if reason in MARKET_REASONS and self.version == 2 and self.markets_known(checks):
            checks[f"{reason} names the first of section 9's checks that fails: frozen, zero_size, too_large, price_range, value_too_large"] = (
                not self.frozen(account) and market_failure(self.markets, body["lots"], body["price"]) == reason
            )

    def on_order_accepted(self, checks, record, body, account, gen):
        checks["an order is refused while its account is frozen (section 4, the freeze)"] = not self.frozen(account)
        self.within_markets(checks, body)
        if body["side"] == "sell":
            self.move(account, "BTC", available=-body["lots"] * LOT, reserved=body["lots"] * LOT)
        else:
            checks["the oracle's money model covers this record (a buy's reserve is not modelled; the vectors hold none)"] = False

    def on_order_rejected(self, checks, record, body, account, gen):
        if body.get("reason") == "frozen":
            checks["frozen names an account with debt (section 4, the freeze)"] = self.frozen(account)
        self.market_reason(checks, body, account)

    def on_request_refused(self, checks, record, body, account, gen):
        if body.get("reason") == "frozen":
            checks["frozen names an account with debt (section 4, the freeze)"] = self.frozen(account)
            checks["a request refused frozen is a modify (section 4, the freeze)"] = body.get("request") == "modify"
        if body.get("request") == "modify":
            self.market_reason(checks, body, account)

    def on_order_replaced(self, checks, record, body, account, gen):
        checks["a modify that changes the price or raises the size is refused while frozen (section 4, the freeze)"] = not self.frozen(account)
        self.within_markets(checks, body)

    def on_snapshot(self, checks, record, body, account, gen):
        self.snapshot_seq = record["seq"]

    def on_deposit_address(self, checks, record, body, account, gen):
        rail, address = body["rail"], body["address"]
        self.key(checks, "deposit_address", (account, rail))
        network = network_of(rail)
        checks["a deposit address no other account and rail holds, and no house address on the network (section 4)"] = (
            self.address_owner.get((network, address)) in (None, (account, rail))
            and not any(network_of(r) == network and a == address for r, a, _ in self.house_addresses)
        )
        self.addresses[(account, rail)] = address
        self.address_owner[(network, address)] = (account, rail)

    def on_house_address(self, checks, record, body, account, gen):
        self.key(checks, "house_address", (body["rail"], body["address"], body["asset"]))
        self.house_addresses.add((body["rail"], body["address"], body["asset"]))

    def disposition(self, checks, record, body, account, gen):
        kind, rail, ident = record["kind"], body["rail"], body["identity"]
        name = canonical(ident)
        self.key(checks, "disposition", (name, body["occurrence"]))
        latest = self.dispositions.get(name)
        checks["a disposition's occurrence is one past the identity's last (section 4)"] = body["occurrence"] == (latest["occurrence"] + 1 if latest else 1)
        checks["a credit waits while the identity's last disposition is live (section 4, deposits)"] = latest is None or not latest["live"]
        amount = int(ident["amount"])
        if kind not in ("foreign_received", "deposit_quarantined"):
            checks["an amount of our asset is at most 2^126 (section 1; a foreign or quarantined transfer may claim up to 2^256 - 1)"] = amount <= AMOUNT
        asset = body.get("asset", asset_of(rail))
        entry = {"occurrence": body["occurrence"], "kind": DISPOSITIONS[kind], "account": account, "asset": asset, "amount": amount, "live": True, "credited_to": None, "reason": body.get("reason")}
        network, to = network_of(rail), ident["to"]
        owner = self.address_owner.get((network, to))
        if kind != "foreign_received":
            over_ceiling = amount > self.limits[asset][0]
            over_flow = not over_ceiling and self.flow[asset] + amount > ADMIT
            if kind == "deposit_quarantined" and asset != asset_of(rail):
                checks["a quarantined wrong_asset paid a deposit address of its rail (section 4)"] = owner is not None and owner[1] == rail
            elif kind == "deposit_quarantined":
                house_here = (rail, to, asset) in self.house_addresses
                house_elsewhere = any(network_of(r) == network and a == to for r, a, _ in self.house_addresses)
                checks["a quarantined transfer paid an address its rail takes: its own deposit or house address, or one nobody holds (section 4, the classification order)"] = (
                    house_here or (owner is not None and owner[1] == rail) or (owner is None and not house_elsewhere)
                )
            if kind == "deposit_quarantined":
                checks["a quarantine's reason holds: over_ceiling above its asset's ceiling, else over_flow past the gross-flow cap (section 3)"] = (body["reason"] == "over_ceiling" and over_ceiling) or (body["reason"] == "over_flow" and over_flow)
            else:
                checks["a transfer above its asset's ceiling or past the gross-flow cap is quarantined, not taken (section 3)"] = not (over_ceiling or over_flow)
        if kind == "deposit_credited":
            checks["a credit's address is bound to its account on its rail (section 4, deposits)"] = self.addresses.get((account, rail)) == to
            checks["a credit is at least its rail's minimum"] = rail in gen.rails and amount >= int(gen.rails[rail]["minimum"])
            checks["no credit on a paused asset's rails (section 4, reconciliation)"] = asset_of(rail) not in self.paused
            checks["a credit keeps the asset's net deposits within its net in force (section 3)"] = self.fits_net(asset, amount)
            self.net[asset] += amount
            self.move(account, asset, available=amount)
        elif kind == "deposit_suspense":
            reason = body["reason"]
            if reason == "below_minimum":
                checks["a below_minimum entry's address is bound and its amount below the minimum"] = owner is not None and owner[1] == rail and rail in gen.rails and amount < int(gen.rails[rail]["minimum"])
            elif reason == "over_limit":
                checks["an over_limit entry's address is bound, its amount at least the minimum, and it would take the asset's net deposits past its net in force (section 3)"] = (
                    owner is not None and owner[1] == rail and rail in gen.rails and amount >= int(gen.rails[rail]["minimum"]) and not self.fits_net(asset, amount)
                )
            elif reason == "unassigned_address":
                checks["an unassigned_address entry's address is bound to no account and no house"] = owner is None and not any(network_of(r) == network and a == to for r, a, _ in self.house_addresses)
            else:
                checks["a wrong_asset entry is a transfer to a deposit address whose rail's asset it is not"] = owner is not None and asset_of(owner[1]) != asset
            self.move(account, asset, available=amount)
        elif kind == "house_funded":
            checks["house funding needs a house address for its rail, address and asset (section 4, deposits)"] = (rail, to, asset) in self.house_addresses
            self.move(account, asset, available=amount)
        if kind not in ("foreign_received", "deposit_quarantined"):
            self.inflow[asset] += amount
            self.flowed(checks, asset, amount, True)
        self.dispositions[name] = entry

    on_house_funded = on_foreign_received = on_deposit_quarantined = on_deposit_credited = on_deposit_suspense = disposition

    def on_deposit_removed(self, checks, record, body, account, gen):
        name = canonical(body["identity"])
        self.key(checks, "deposit_removed", (name, body["occurrence"]))
        entry = self.dispositions.get(name)
        ok = entry is not None and entry["live"] and entry["occurrence"] == body["occurrence"]
        checks["deposit_removed names the identity's live disposition (section 4, deposits)"] = ok
        if not ok:
            return
        if entry["kind"] == "credited":
            target = entry["account"]
        elif entry["kind"] == "suspense":
            target = entry["credited_to"] or entry["account"]
        elif entry["kind"] == "house":
            target = entry["account"]
        else:
            target = None
        checks["deposit_removed names the account the money is taken from (section 4)"] = account == target
        if entry["kind"] == "credited" or (entry["kind"] == "suspense" and entry["credited_to"]):
            self.net[entry["asset"]] -= entry["amount"]
        if target is not None:
            self.move(target, entry["asset"], available=-entry["amount"])
            self.inflow[entry["asset"]] -= entry["amount"]
            self.flowed(checks, entry["asset"], entry["amount"], False)
        entry["live"] = False

    def on_suspense_credited(self, checks, record, body, account, gen):
        name = canonical(body["identity"])
        self.key(checks, "suspense_credited", (name, body["occurrence"]))
        entry = self.dispositions.get(name)
        ok = entry is not None and entry["kind"] == "suspense" and entry["live"] and entry["occurrence"] == body["occurrence"] and entry["credited_to"] is None
        checks["suspense_credited names a live, uncredited suspense entry (section 4)"] = ok
        if not ok:
            return
        checks["a wrong_asset entry, or one of a gas asset, is never credited to an account (section 4)"] = entry["reason"] != "wrong_asset" and entry["asset"] in USER_ASSETS
        checks["a suspense_credited keeps the asset's net deposits within its net in force (section 3)"] = self.fits_net(entry["asset"], entry["amount"])
        self.net[entry["asset"]] += entry["amount"]
        self.move(entry["account"], entry["asset"], available=-entry["amount"])
        self.move(account, entry["asset"], available=entry["amount"])
        entry["credited_to"] = account

    def on_withdrawal_requested(self, checks, record, body, account, gen):
        rail = body["rail"]
        self.key(checks, "withdrawal_requested", (account, body["client_id"]))
        asset = asset_of(rail)
        amount = int(body["amount"]) + int(body["fee"])
        checks["a withdrawal request keeps its asset's gross flow within 2^125 (section 3)"] = self.flow[asset] + amount <= ADMIT
        checks["a withdrawal is refused while its account is frozen (section 4)"] = not self.frozen(account)
        checks["a withdrawal is at least its rail's minimum"] = rail in gen.rails and int(body["amount"]) >= int(gen.rails[rail]["minimum"])
        checks["a withdrawal request is at most the account's available in the asset (section 4)"] = amount <= self.balance_of(account, asset)[0]
        day = day_of(record["time"])
        newest, everyone = self.exchange_daily.get(asset, (day, 0))
        checks["a withdrawal request is not on a UTC day before the asset's newest request's (section 4)"] = day >= newest
        kept_day, kept = self.daily.get((account, asset), (day, 0))
        self.daily[(account, asset)] = (day, (kept if kept_day == day else 0) + int(body["amount"]))
        self.exchange_daily[asset] = (day, (everyone if newest == day else 0) + int(body["amount"]))
        limit, exchange = (self.limits[asset][1], self.limits[asset][2]) if asset in self.limits else (None, None)
        checks["the account's withdrawals of the asset on the UTC day stay within the asset's day in force (section 4)"] = limit is not None and self.daily[(account, asset)][1] <= limit
        checks["the exchange's withdrawals of the asset on the UTC day stay within the asset's exchange_day in force (section 4)"] = exchange is None or self.exchange_daily[asset][1] <= exchange
        self.withdrawals[record["seq"]] = Withdrawal(account, body)
        self.move(account, asset, available=-amount, held=amount)

    def withdrawal(self, checks, body, account):
        w = self.withdrawals.get(body["id"])
        ok = w is not None and w.account == account
        checks["the record names a withdrawal of its account by its id (section 4)"] = ok
        return w if ok else None

    def on_withdrawal_cancelled(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_cancelled", body["id"])
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        checks["withdrawal_cancelled only from requested (the state machine)"] = w.state == "requested"
        w.state = "cancelled"
        total = w.amount + w.fee
        self.move(account, asset_of(w.rail), available=total, held=-total)

    def on_withdrawal_prepared(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_prepared", (body["id"], body["attempt"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        attempt = body["attempt"]
        newest = max(w.attempts) if w.attempts else 0
        checks["an attempt is one past the withdrawal's last prepared attempt"] = attempt == newest + 1
        if w.state == "requested":
            ok = body["kind"] == "send" and attempt == 1
        elif w.state == "in_flight":
            ok = True
        elif w.state == "sending":
            results = w.broadcasts.get(newest, [])
            ok = bool(results) and results[-1] == "refused"
        else:
            ok = False
        checks["withdrawal_prepared from requested (a send, attempt 1), in_flight, or sending after a refused broadcast (the state machine)"] = ok
        checks["no attempt on a paused asset's rails (section 4, reconciliation)"] = asset_of(w.rail) not in self.paused
        w.attempts[attempt] = {"kind": body["kind"], "txid": body["txid"], "network_fee": int(body["network_fee"]), "sent": False}
        w.state = "sending"

    def on_withdrawal_sent(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_sent", (body["id"], body["attempt"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        unsent = [n for n, a in w.attempts.items() if not a["sent"]]
        checks["withdrawal_sent from sending, naming the newest prepared attempt not yet sent (the state machine)"] = w.state == "sending" and unsent and body["attempt"] == max(unsent)
        a = w.attempts.get(body["attempt"])
        checks["withdrawal_sent's txid is its attempt's"] = a is not None and a["txid"] == body["txid"]
        if a:
            a["sent"] = True
        w.state = "in_flight"

    def on_withdrawal_broadcast(self, checks, record, body, account, gen):
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        checks["a broadcast follows its attempt's withdrawal_prepared"] = body["attempt"] in w.attempts
        w.broadcasts.setdefault(body["attempt"], []).append(body["result"])

    def fits_net(self, asset, amount):
        cap = self.limits[asset][3] if asset in self.limits else None
        return cap is None or self.net[asset] + amount <= cap

    def settle(self, checks, w, account, sign, amount_from, nf):
        asset, coin = asset_of(w.rail), fee_coin(w.rail)
        self.net[asset] -= sign * amount_from
        self.outflow[asset] += sign * amount_from
        self.outflow[coin] += sign * nf
        self.flowed(checks, asset, amount_from, False)
        self.flowed(checks, coin, nf, False)
        self.move(ledger_id("01", coin), coin, available=-sign * nf)

    def on_withdrawal_completed(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_completed", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        a = w.attempts.get(body["attempt"])
        checks["withdrawal_completed from sending or in_flight (the state machine)"] = w.state in ("sending", "in_flight")
        checks["withdrawal_completed names a prepared send or bump with its txid"] = a is not None and a["kind"] in ("send", "bump") and a["txid"] == body["txid"]
        checks["a completion's network_fee is its attempt's prepared network_fee (section 4, network fees)"] = a is not None and int(body["network_fee"]) == a["network_fee"]
        checks["no completion of an attempt a live paid-twice record names"] = not w.live(w.paid_twice, attempt=body["attempt"])
        checks["a completion's occurrence is one past its attempt's last completion or paid-twice"] = body["occurrence"] == max(w.occurrences(body["attempt"]), default=0) + 1
        w.completions.append({"attempt": body["attempt"], "occurrence": body["occurrence"], "live": True, "network_fee": int(body["network_fee"])})
        w.state = "completed"
        total = w.amount + w.fee
        self.move(account, asset_of(w.rail), held=-total)
        self.fees[asset_of(w.rail)] += w.fee
        self.settle(checks, w, account, 1, w.amount, int(body["network_fee"]))

    def on_withdrawal_reopened(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_reopened", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        live = w.live(w.completions, attempt=body["attempt"], occurrence=body["occurrence"])
        checks["withdrawal_reopened from completed, naming its live completion (the state machine)"] = w.state == "completed" and bool(live)
        if not live:
            return
        live[0]["live"] = False
        w.state = "in_flight"
        total = w.amount + w.fee
        self.move(account, asset_of(w.rail), held=total)
        self.fees[asset_of(w.rail)] -= w.fee
        self.settle(checks, w, account, -1, w.amount, live[0]["network_fee"])
        others = sorted((p for p in w.live(w.paid_twice) if p["attempt"] != body["attempt"]), key=lambda p: p["attempt"])
        if others:
            p = others[0]
            self.expect = [
                ("withdrawal_paid_twice_reversed", {"id": body["id"], "attempt": p["attempt"], "occurrence": p["occurrence"]}),
                ("withdrawal_completed", {"id": body["id"], "attempt": p["attempt"], "occurrence": max(w.occurrences(p["attempt"])) + 1, "txid": p["txid"], "block": p["block"], "network_fee": str(p["network_fee"])}),
            ]

    def on_withdrawal_paid_twice(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_paid_twice", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        a = w.attempts.get(body["attempt"])
        completed = w.live(w.completions)
        checks["withdrawal_paid_twice after a live completion, naming another prepared send or bump with its txid"] = (
            bool(completed) and a is not None and a["kind"] in ("send", "bump") and a["txid"] == body["txid"] and completed[0]["attempt"] != body["attempt"]
        )
        checks["no second live paid-twice record for an attempt"] = not w.live(w.paid_twice, attempt=body["attempt"])
        checks["a paid-twice amount is its withdrawal's"] = int(body["amount"]) == w.amount
        checks["a paid-twice network_fee is its attempt's prepared network_fee (section 4, network fees)"] = a is not None and int(body["network_fee"]) == a["network_fee"]
        checks["a paid-twice occurrence is one past its attempt's last completion or paid-twice"] = body["occurrence"] == max(w.occurrences(body["attempt"]), default=0) + 1
        w.paid_twice.append({"attempt": body["attempt"], "occurrence": body["occurrence"], "live": True, "network_fee": int(body["network_fee"]), "txid": body["txid"], "block": body["block"]})
        self.move(account, asset_of(w.rail), available=-w.amount)
        self.settle(checks, w, account, 1, w.amount, int(body["network_fee"]))

    def on_withdrawal_paid_twice_reversed(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_paid_twice_reversed", (body["id"], body["attempt"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        live = w.live(w.paid_twice, attempt=body["attempt"], occurrence=body["occurrence"])
        checks["withdrawal_paid_twice_reversed names a live paid-twice record"] = bool(live)
        if not live:
            return
        live[0]["live"] = False
        self.move(account, asset_of(w.rail), available=w.amount)
        self.settle(checks, w, account, -1, w.amount, live[0]["network_fee"])

    def on_withdrawal_failed(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_failed", (body["id"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        checks["withdrawal_failed from sending or in_flight (the state machine)"] = w.state in ("sending", "in_flight")
        sends = sorted(n for n, a in w.attempts.items() if a["kind"] in ("send", "bump"))
        checks["a failure's proof names every prepared send and bump"] = [e["attempt"] for e in body["proof"]] == sends
        ours = {a["txid"]: a["network_fee"] for a in w.attempts.values()}
        spent = {s["txid"] for e in body["proof"] for s in e["spenders"]}
        checks["a failure's network_fee is the prepared network_fee of our attempts among its spenders (section 4, network fees)"] = int(body["network_fee"]) == sum(ours[t] for t in spent if t in ours)
        checks["a failure's occurrence is one past the withdrawal's last"] = body["occurrence"] == len(w.failures) + 1
        w.failures.append({"occurrence": body["occurrence"], "live": True, "network_fee": int(body["network_fee"])})
        w.state = "failed"
        total = w.amount + w.fee
        self.move(account, asset_of(w.rail), available=total, held=-total)
        self.settle(checks, w, account, 1, 0, int(body["network_fee"]))

    def on_withdrawal_failure_reversed(self, checks, record, body, account, gen):
        self.key(checks, "withdrawal_failure_reversed", (body["id"], body["occurrence"]))
        w = self.withdrawal(checks, body, account)
        if not w:
            return
        live = w.live(w.failures, occurrence=body["occurrence"])
        checks["withdrawal_failure_reversed from failed, naming the live failure (the state machine)"] = w.state == "failed" and bool(live)
        if not live:
            return
        live[0]["live"] = False
        w.state = "in_flight"
        total = w.amount + w.fee
        self.move(account, asset_of(w.rail), available=-total, held=total)
        self.settle(checks, w, account, -1, 0, live[0]["network_fee"])

    def on_house_adjusted(self, checks, record, body, account, gen):
        checks["a nonce neither signed kind used before (section 4): a nonce is never seen twice"] = body["nonce"] not in self.nonces
        self.nonces.add(body["nonce"])
        amount = signed_value(body["amount"])
        checks["a house_adjusted is within its asset's ceiling in force (section 1)"] = abs(amount) <= self.limits[body["asset"]][0]
        self.adjusted[body["asset"]] += amount
        self.flowed(checks, body["asset"], amount, True)
        self.move(account, body["asset"], available=amount)

    def on_limits_changed(self, checks, record, body, account, gen):
        checks["a nonce neither signed kind used before (section 4): a nonce is never seen twice"] = body["nonce"] not in self.nonces
        self.nonces.add(body["nonce"])
        if limits_check(checks, body["limits"], list(gen.rails.values())):
            limits = limits_of(body["limits"])
            effective = self.markets_next if self.markets_next is not None else self.markets
            checks["a limits_changed differs from the limits in force or the effective next markets (sections 4 and 9)"] = limits != self.limits or body["markets"] != effective
            self.limits = limits
            self.markets_next = None if body["markets"] == self.markets else body["markets"]

    def on_custody_cursor(self, checks, record, body, account, gen):
        position = body["position"]
        self.key(checks, "custody_cursor", (body["rail"], body["feed"], canonical(position)))
        last = self.cursors.get((body["rail"], body["feed"]))
        checks["a cursor never goes back, and one height has one hash (section 4)"] = last is None or position["height"] > last["height"]
        self.cursors[(body["rail"], body["feed"])] = position

    def on_reconciliation(self, checks, record, body, account, gen):
        asset, cut = body["asset"], body["cut"]
        self.key(checks, "reconciliation", (asset, canonical(cut)))
        last = self.reconciled.get(asset, 0)
        checks["the cut is at or after the asset's last reconciliation, at or after the newest snapshot record, and before the record (section 4)"] = (
            self.on_chain(cut["gen"], cut["seq"]) and last <= cut["seq"] >= self.snapshot_seq and cut["seq"] < record["seq"]
        )
        checks["owed is U + S + H + F of the asset at the cut (section 4)"] = signed_value(body["owed"]) == self.sums.get(cut["seq"], {}).get(asset)
        checks["heights names every rail of the asset once, and no other"] = [x["rail"] for x in body["heights"]] == sorted(r for r in gen.rails if asset_of(r) == asset)
        outs_ok = True
        for o in body["final_unjournaled_out"]:
            w = self.withdrawals.get(o["id"])
            a = w.attempts.get(o["attempt"]) if w else None
            if a is None or not (asset_of(w.rail) == asset or fee_coin(w.rail) == asset):
                outs_ok = False
            elif a["kind"] == "cancel" and (fee_coin(w.rail) != asset or int(o["amount"]) != a["network_fee"]):
                outs_ok = False
        checks["every out entry names a prepared attempt on the asset's rails or whose fee coin it is; a cancel's is its network fee, in the fee coin's record"] = outs_ok
        checks["every final_unjournaled_in amount is at most 2^126, since the holdings include it (section 4)"] = all(int(x["amount"]) <= AMOUNT for x in body["final_unjournaled_in"])
        total = int(body["holdings"]) + sum(int(o["amount"]) for o in body["final_unjournaled_out"]) - sum(int(x["amount"]) for x in body["final_unjournaled_in"]) - signed_value(body["owed"])
        checks["holdings + out - in - owed = difference (section 4)"] = total == signed_value(body["difference"])
        self.reconciled[asset] = record["seq"]
        if signed_value(body["difference"]) < 0:
            self.paused.add(asset)
        else:
            self.paused.discard(asset)


def custody_checks(j, record, gen):
    kind, body, account = record["kind"], record["body"], record["account"]
    checks = {}
    schema = SCHEMAS[kind]
    fields_ok = isinstance(body, dict) and set(body) == set(schema)
    checks[f"{kind} has exactly its fields (record format 2, section 4)"] = fields_ok
    if not fields_ok:
        return checks, False
    typed = True
    for field, ok in schema.items():
        good = bool(ok(body[field]))
        checks[f"{kind}.{field} has its type and grammar"] = good
        typed = typed and good
    if not typed:
        return checks, False
    rail = body.get("rail")
    if rail is not None:
        checks[f"{kind}.rail is one of the generation's rails (section 4)"] = rail in gen.rails
        if rail not in gen.rails:
            return checks, False
    if "identity" in body:
        problems = identity_problems(body["identity"], rail)
        checks[f"{kind}.identity's network is its rail's ({'; '.join(problems) or 'ok'})"] = not problems
    if kind in NULL_ACCOUNT:
        checks[f"{kind}'s account is null"] = account is None
    elif kind in HOUSE_ACCOUNT:
        checks[f"{kind}'s account is the house of its asset (section 3)"] = account == ledger_id("01", body["asset"])
    elif kind == "deposit_suspense":
        checks["deposit_suspense's account is the suspense of its asset (section 3)"] = account == ledger_id("02", body["asset"])
    elif kind == "deposit_removed":
        checks["deposit_removed's account is a user, a ledger or null"] = account is None or isinstance(account, str)
    else:
        checks[f"{kind}'s account is a user, not a ledger"] = isinstance(account, str) and account not in LEDGERS
    if kind in ("house_address", "house_funded"):
        checks[f"{kind}.asset is its rail's asset"] = body["asset"] == asset_of(rail)
    if kind in ("deposit_address", "withdrawal_requested"):
        checks[f"{kind} is on a user asset's rail, not a gas asset's"] = asset_of(rail) in USER_ASSETS
    if kind in ("deposit_credited", "house_funded"):
        checks[f"{kind}'s token is its rail's token"] = body["identity"]["token"] == gen.rails[rail]["token"]
    if kind == "deposit_suspense":
        token = body["identity"]["token"]
        if body["reason"] == "wrong_asset":
            others = [r for r in gen.rails.values() if network_of(r["rail"]) == network_of(rail) and r["rail"] != rail and r["token"] == token]
            checks["a wrong_asset entry's token is another rail's on the network, and its asset that rail's"] = len(others) == 1 and body["asset"] == asset_of(others[0]["rail"])
        else:
            checks["deposit_suspense's token is its rail's token and its asset the rail's"] = token == gen.rails[rail]["token"] and body["asset"] == asset_of(rail)
    if kind == "deposit_quarantined":
        token = body["identity"]["token"]
        own = token == gen.rails[rail]["token"] and body["asset"] == asset_of(rail)
        others = [r for r in gen.rails.values() if network_of(r["rail"]) == network_of(rail) and r["rail"] != rail and r["token"] == token]
        wrong = len(others) == 1 and body["asset"] == asset_of(others[0]["rail"])
        checks["a quarantine's token is its rail's and its asset the rail's, or another rail's token on the network and that rail's asset (section 4)"] = own or wrong
    if kind == "foreign_received":
        token = body["identity"]["token"]
        checks["a foreign entry's token is none of the network's rails'"] = all(r["token"] != token for r in gen.rails.values() if network_of(r["rail"]) == network_of(rail))
    if kind == "withdrawal_broadcast":
        checks["a broadcast reason is text only with refused"] = (body["reason"] is None) or body["result"] == "refused"
    if kind in ("house_adjusted", "limits_changed"):
        sigs = body["operators"]
        checks["both of the generation's operator keys sign"] = sorted(s["operator"] for s in sigs) == gen.operators
        unsigned = {k: v for k, v in body.items() if k != "operators"}
        tag = b"fbx-limits-changed-v1" if kind == "limits_changed" else b"fbx-house-adjusted-v1"
        message = tag + canonical(unsigned).encode()
        checks[f"each {kind} signature verifies against its operator key (Ed25519, RFC 8032)"] = all(
            ed25519_rfc8032.verify(bytes.fromhex(s["operator"]), message, bytes.fromhex(s["signature"])) for s in sigs
        )
    if kind == "house_adjusted":
        amount = signed_value(body["amount"])
        checks["loss is negative, gain positive, seed only without rails"] = (
            (body["reason"] == "loss" and amount < 0) or (body["reason"] == "gain" and amount > 0) or (body["reason"] == "seed" and amount > 0 and not gen.rails)
        )
    if kind == "segment_confirmed":
        key_gen, first = body["segment"].split("/")
        first, last = int(first), body["last"]
        in_range = [j.active(key_gen, s) for s in range(first, last["seq"] + 1)]
        checks["the segment's last is in the key's generation, a format-2 one"] = last["gen"] == key_gen and key_gen in j.generations and j.generations[key_gen].fmt == 2
        checks["the range runs from the key's first record to last, every record of it on the active chain and before the confirmation"] = (
            first <= last["seq"] < record["seq"] and all(r is not None for r in in_range)
        )
        checks["the range holds an outcome"] = any(r is not None and r["kind"] == "outcome" for r in in_range)
        previous = j.confirmed_last
        checks["the key's first record is past the previous confirmation's last"] = previous is None or first > previous
        pending = [s for g, s in j.active_outcomes() if previous is None or s > previous]
        checks["the oldest unconfirmed outcome of a format-2 generation is in this segment"] = not pending or first <= pending[0] <= last["seq"]
        j.confirmed_last = last["seq"]
    return checks, True


LEDGER_KINDS = HOUSE_ACCOUNT | {"deposit_suspense", "deposit_removed", "balance"}


def key_checks(record, replay, fmt):
    kind, body, account = record["kind"], record["body"], record["account"]
    checks = {f"{kind} exists only in format 2": fmt == 2}
    fields = {"key_id"} | ({"permissions", "ip_ranges"} if kind != "key_revoked" else set()) | ({"operation_id"} if kind == "key_created" else set())
    checks[f"{kind} has exactly its fields"] = set(body) == fields
    if set(body) != fields:
        return checks
    def hex_id(v):
        return isinstance(v, str) and re.fullmatch(r"[0-9a-f]{32}", v) is not None
    checks["a key record names a user account"] = hex_id(account) and account not in LEDGERS
    for field in fields:
        v = body[field]
        if field in ("key_id", "operation_id"):
            valid = hex_id(v)
        elif field == "permissions":
            valid = isinstance(v, list) and all(isinstance(x, str) for x in v) and v in (["read"], ["read", "trade"], ["read", "withdraw"], ["read", "trade", "withdraw"])
        else:
            valid = isinstance(v, list) and all(isinstance(x, str) for x in v)
            if valid:
                try:
                    valid = all(str(ipaddress.ip_network(x, strict=True)) == x for x in v) and v == sorted(set(v))
                except ValueError:
                    valid = False
        checks[f"{kind}.{field} has its type and grammar"] = valid
    if not all(checks.values()):
        return checks
    if kind != "key_revoked":
        checks["withdraw permission requires an IP range"] = "withdraw" not in body["permissions"] or bool(body["ip_ranges"])
    key = body["key_id"]
    prior = replay.production_keys.get(key)
    if kind == "key_created":
        op = (account, body["operation_id"])
        checks["a key id is created once"] = prior is None
        checks["a creation operation id is used once per account; reuse conflicts"] = op not in replay.creation_ops
        if all(checks.values()):
            replay.creation_ops.add(op)
            replay.production_keys[key] = (account, body["permissions"], body["ip_ranges"], "created")
    else:
        checks["a key change names an existing key owned by the account"] = prior is not None and prior[0] == account
        checks["a revoked key cannot change scopes or be revoked again"] = prior is not None and prior[3] == "created"
        if all(checks.values()):
            replay.production_keys[key] = (account, body.get("permissions", prior[1]), body.get("ip_ranges", prior[2]), "revoked" if kind == "key_revoked" else "created")
    return checks


def account_opened_checks(record, fmt):
    account = record["account"]
    return {
        "an account opened under format 2 never starts with ff, the ledgers' prefix (section 3); a format-1 account's random id may": (
            isinstance(account, str) and (fmt != 2 or not account.startswith("ff"))
        ),
    }


def balance_checks(record, fmt):
    body, account = record["body"], record["account"]
    checks = {}
    if fmt == 1:
        checks["a balance names its asset by id and its book or null (sections 3 and 6)"] = body["asset"] in ("BTC", "USDT") and body["book"] in (None, "BTC-USDT")
        if body["asset"] == "BTC":
            checks["a BTC balance is whole lots of 10,000 satoshis"] = all(int(body[k]) % 10000 == 0 for k in ("available", "reserved"))
        return checks, True
    fields = isinstance(body, dict) and set(body) == {"asset", "available", "book", "held", "reserved"}
    checks["a format-2 balance has asset, available, book, held and reserved (record format 2, section 2)"] = fields
    if not fields:
        return checks, False
    typed = is_signed(body["available"]) and is_decimal(body["held"]) and is_decimal(body["reserved"]) and body["asset"] in ASSET_IDS and body["book"] in (None, "BTC-USDT")
    checks["available is a signed decimal string, held and reserved decimal strings, the asset format 2's and the book the one book or null"] = typed
    if not typed:
        return checks, False
    if body["asset"] == "BTC":
        checks["a BTC reserve is whole lots of 10,000 satoshis (format 2 lifts the rule for available and held only)"] = int(body["reserved"]) % 10000 == 0
    if account in LEDGERS:
        checks["a ledger balance is of its id's asset (section 3)"] = LEDGERS[account][1] == body["asset"]
        checks["a ledger balance has no book, nothing held or reserved"] = body["book"] is None and body["held"] == "0" and body["reserved"] == "0"
    else:
        checks["a user balance names a user asset, not a gas asset"] = body["asset"] in USER_ASSETS
    return checks, True


class Journal:
    def __init__(self, name):
        self.name = name
        self.hashes = {}
        self.records = {}
        self.orphaned = set()
        self.generations = {}
        self.launches = {}
        self.confirmed_last = None
        self.tail = None
        self.replay = Replay()
        self.states = {}

    def active(self, gen, seq):
        record = self.records.get((gen, seq))
        return None if record is None or (gen, seq) in self.orphaned else record

    def active_outcomes(self):
        return sorted(
            ((g, s) for (g, s), r in self.records.items()
             if r["kind"] == "outcome" and (g, s) not in self.orphaned and g in self.generations and self.generations[g].fmt == 2),
            key=lambda p: p[1],
        )


def upgrade_checks(j, record, body, fmt):
    checks = {}
    fields = isinstance(body, dict) and set(body) == {"assets", "baseline", "fees", "from_format", "limits", "markets", "operators", "parent_gen", "parent_hash", "parent_seq", "rails", "rule_version"}
    checks["format_upgrade has exactly its fields (record format 2, section 4)"] = fields
    if not fields:
        return checks
    parent = j.generations.get(body["parent_gen"]) if isinstance(body["parent_gen"], str) else None
    checks["format_upgrade's account is null"] = record["account"] is None
    checks["format_upgrade is a format-2 record"] = fmt == 2
    checks["format_upgrade is refused while a format-1 account holds one of the twelve ledger ids (section 3)"] = not (j.replay.users_1 & LEDGERS.keys())
    checks["format_upgrade's from_format, parent_seq and rule_version are integers"] = all(type(body[k]) is int for k in ("from_format", "parent_seq", "rule_version"))
    checks["format_upgrade chains from the tail of its parent"] = (
        record["prev"] == body["parent_hash"] == j.hashes.get((body["parent_gen"], body["parent_seq"])) and (body["parent_gen"], body["parent_seq"]) == j.tail
    )
    checks["format_upgrade continues its parent's numbers"] = type(body["parent_seq"]) is int and record["seq"] == body["parent_seq"] + 1
    checks["from_format is its parent's format and below its own"] = parent is not None and type(body["from_format"]) is int and body["from_format"] == parent.fmt and body["from_format"] < record["fmt"]
    checks["format_upgrade lists format 2's four assets and rule version 2 (section 9)"] = body["assets"] == ASSETS_2 and type(body["rule_version"]) is int and body["rule_version"] == 2
    problems = rails_problems(body["rails"])
    checks[f"format_upgrade's rails are format 2's ({'; '.join(problems) or 'ok'})"] = not problems
    checks["format_upgrade carries two operator keys, 64 hex, sorted, distinct"] = is_operator_keys(body["operators"])
    checks["each of format_upgrade's operator keys is an Ed25519 point's canonical encoding (RFC 8032)"] = is_operator_keys(body["operators"]) and all(is_point(k) for k in body["operators"])
    if limits_check(checks, body["limits"], body["rails"] if isinstance(body["rails"], list) else []):
        j.replay.limits = limits_of(body["limits"])
    if markets_check(checks, body["markets"]):
        j.replay.markets_next = body["markets"]
    gas = {"ETH", "TRX"}
    grammar = all(
        isinstance(body[m], dict) and sorted(body[m]) == ASSET_IDS and all(is_decimal(body[m][a]) for a in ASSET_IDS)
        and all(body[m][a] == "0" for a in (gas if m == "baseline" else gas | {"BTC"}))
        for m in ("baseline", "fees")
    )
    checks["format_upgrade's baseline and fees hold the four assets, as section 4's amounts, gas assets 0 and fees only USDT (section 4, amended 2026-11-13)"] = grammar
    if grammar:
        checks["format_upgrade's baseline is U + F of each asset at its parent (section 4)"] = all(int(body["baseline"][a]) == j.replay.base[a] for a in ASSET_IDS)
        checks["format_upgrade's fees is F of each asset at its parent (section 3)"] = all(int(body["fees"][a]) == j.replay.fees[a] for a in ASSET_IDS)
    return checks


def journal_checks(j, record, item):
    checks = {
        "canonical form": canonical(record) == item["line"],
        "hash": hashlib.sha256(item["line"].encode()).hexdigest() == item["hash"],
        "integers within 2^53": all(abs(n) <= LIMIT for n in numbers(record)),
        "fields": set(record) == {"account", "body", "fmt", "gen", "kind", "prev", "seq", "time"},
        "record format 1 or 2": type(record.get("fmt")) is int and record.get("fmt") in (1, 2),
        "the record's time has the record grammar": is_str(record.get("time"), TIME),
    }
    if not checks["fields"] or not isinstance(record["body"], dict) or not checks["record format 1 or 2"]:
        return checks
    kind, body = record["kind"], record["body"]
    gen = j.generations.get(record["gen"])
    if kind in ("launch", "format_upgrade", "region_loss_recovery"):
        if kind == "region_loss_recovery":
            parent = j.generations.get(body.get("parent_gen"))
            gen = Generation(record["fmt"], list(parent.rails.values()) if parent else [], parent.operators if parent else [])
            checks["a recovery keeps its parent's format (record format 2, section 1)"] = parent is not None and parent.fmt == record["fmt"]
            checks["a recovery's parent is on the active chain"] = j.active(body.get("parent_gen"), body.get("parent_seq")) is not None
            for (g, s) in list(j.records):
                if isinstance(body.get("parent_seq"), int) and s > body["parent_seq"]:
                    j.orphaned.add((g, s))
            restored = j.states.get((body.get("parent_gen"), body.get("parent_seq")))
            if restored is not None:
                j.replay = copy.deepcopy(restored[0])
                j.confirmed_last = restored[1]
        else:
            gen = Generation(record["fmt"], body.get("rails"), body.get("operators"))
        checks["a generation starts once"] = record["gen"] not in j.generations
        j.generations.setdefault(record["gen"], gen)
    if gen is None:
        checks["the record belongs to a generation the journal started"] = False
        return checks
    checks["the record's fmt is its generation's first record's (record format 2, section 1)"] = record["fmt"] == gen.fmt
    fmt = gen.fmt
    r = j.replay
    r.chain = j.active
    if fmt == 1:
        r.format_1(record)
    if kind == "format_upgrade":
        r.upgrade(checks, j.tail[1] if j.tail else 0)
    elif fmt == 2 and kind != "balance":
        r.finish(checks, j.tail[1] if j.tail else 0)
    if kind == "launch":
        if fmt == 1:
            checks["the launch lists format 1's assets (record format 1, section 3)"] = body == {"assets": ASSETS_1, "rule_version": 1}
            r.version = 1
        else:
            checks["a format-2 launch has assets, limits, markets, operators, rails and rule_version (record format 2, sections 2 and 9)"] = set(body) == {"assets", "limits", "markets", "operators", "rails", "rule_version"}
            checks["a format-2 launch lists format 2's four assets and rule version 2 (section 9)"] = body.get("assets") == ASSETS_2 and type(body.get("rule_version")) is int and body.get("rule_version") == 2
            r.version = 2
            if markets_check(checks, body.get("markets")):
                r.markets = body["markets"]
            problems = rails_problems(body.get("rails"))
            checks[f"a format-2 launch's rails are format 2's ({'; '.join(problems) or 'ok'})"] = not problems
            checks["a format-2 launch carries two operator keys, 64 hex, sorted, distinct"] = is_operator_keys(body.get("operators"))
            checks["each of a format-2 launch's operator keys is an Ed25519 point's canonical encoding (RFC 8032)"] = is_operator_keys(body.get("operators")) and all(is_point(k) for k in body["operators"])
            if limits_check(checks, body.get("limits"), body.get("rails") if isinstance(body.get("rails"), list) else []):
                r.limits = limits_of(body["limits"])
    if kind == "format_upgrade":
        checks.update(upgrade_checks(j, record, body, fmt))
    if kind == "book_listed":
        checks["the listing has exactly section 5's values, with its launch's rule version (section 9)"] = body == dict(LISTING, rule_version=2 if fmt == 2 else 1)
        checks["the listing comes right after the launch"] = record["seq"] == 2 and j.launches.get(record["gen"]) == 1
    if kind == "launch":
        j.launches[record["gen"]] = record["seq"]
    if kind == "outcome":
        e = body.get("clock_error_ns")
        checks["an outcome carries its clock's error, 0 to 2^53 - 1 (Records 7)"] = type(e) is int and 0 <= e <= LIMIT
    if kind == "faucet_credit":
        checks["the faucet credits 0.1 BTC in satoshis and 10,000 USDT (record format 1, section 6)"] = body.get("credits") == [
            {"amount": "10000000", "asset": "BTC"},
            {"amount": "10000000000", "asset": "USDT"},
        ]
    if kind == "seal":
        checks["a seal's commitment is one of the published fbx-seal-v3 vectors' C (record format 1, section 7)"] = body.get("commitment") in COMMITMENTS
        checks["a seal names the version of the batch it seals: the one open since the seal before, 1 until the first seal after an upgrade (section 9)"] = body.get("rule_version") == r.version
        if fmt == 2:
            r.version = 2
            if r.markets_next is not None:
                r.markets, r.markets_next = r.markets_next, None
    if kind in BOOK_KINDS:
        checks["a record about the book names it (record format 1, section 4)"] = body.get("book") == "BTC-USDT"
    if kind in ("order_rejected", "request_refused") and body.get("reason") == "frozen":
        checks["the reject name frozen exists only in format 2 (record format 2, section 2)"] = fmt == 2
    if kind in ("order_rejected", "request_refused") and body.get("reason") in ("price_range", "value_too_large"):
        checks["the reject names price_range and value_too_large exist only in a version-2 batch (section 9)"] = fmt == 2 and r.version == 2
    if kind == "account_opened":
        checks.update(account_opened_checks(record, fmt))
    if fmt == 2 and record["account"] in LEDGERS and kind not in LEDGER_KINDS:
        checks["a record names a ledger id only in a ledger's own kinds and balances (section 3)"] = False
    if kind in NO_BOOK:
        checks["a record about no book has no book field"] = "book" not in body
    replayable = True
    if kind == "balance":
        more, replayable = balance_checks(record, fmt)
        checks.update(more)
        if fmt == 2 and replayable:
            r.balance(checks, record)
    if kind in KEY_KINDS:
        checks.update(key_checks(record, r, fmt))
    if kind in CUSTODY_KINDS:
        checks[f"{kind} exists only in format 2"] = fmt == 2
        if kind != "format_upgrade" and fmt == 2:
            more, replayable = custody_checks(j, record, gen)
            checks.update(more)
    if kind == "snapshot":
        allowed = (4,) if fmt == 2 else (1, 2, 3)
        checks["a snapshot names its format's encoding (3 or below under format 1, 4 under format 2) and covers the record before it (record format 2, section 6)"] = (
            body.get("format") in allowed and (body.get("covers_gen"), body.get("covers_seq")) == (record["gen"], record["seq"] - 1)
        )
    if fmt == 2 and kind != "balance" and replayable:
        r.record(checks, record, gen)
    if kind == "region_loss_recovery":
        checks["recovery chains from its parent"] = record["prev"] == body.get("parent_hash") == j.hashes.get((body.get("parent_gen"), body.get("parent_seq")))
        checks["recovery continues the parent's numbers"] = isinstance(body.get("parent_seq"), int) and record["seq"] == body["parent_seq"] + 1
    elif kind == "format_upgrade":
        pass
    elif record["seq"] > 1:
        checks["chains from the record before"] = record["prev"] == j.hashes.get((record["gen"], record["seq"] - 1))
    else:
        checks["launch has a zero prev"] = record["prev"] == "0" * 64
    return checks


def run(journal, items):
    fails = 0
    for i, item in enumerate(items):
        record = json.loads(item["line"])
        checks = journal_checks(journal, record, item)
        journal.hashes[(record.get("gen"), record.get("seq"))] = item["hash"]
        journal.records[(record.get("gen"), record.get("seq"))] = record
        journal.tail = (record.get("gen"), record.get("seq"))
        journal.replay.chain = None
        journal.states[journal.tail] = (copy.deepcopy(journal.replay), journal.confirmed_last)
        for name, ok in checks.items():
            fails += not ok
            print(f"{'PASS' if ok else 'FAIL'} {journal.name} line {i + 1} ({record.get('kind')}): {name}")
    if journal.generations and any(g.fmt == 2 for g in journal.generations.values()):
        checks = {}
        journal.replay.finish(checks, journal.tail[1])
        checks["the journal does not end inside a reopening's transaction"] = not journal.replay.expect
        for name, ok in checks.items():
            fails += not ok
            print(f"{'PASS' if ok else 'FAIL'} {journal.name} end: {name}")
    return fails


def main():
    lines, lines_2 = (Path(sys.argv[1]), Path(sys.argv[2])) if len(sys.argv) == 3 else (LINES, LINES_FORMAT_2)
    fails = run(Journal("format 1"), json.loads(lines.read_text()))
    doc = json.loads(lines_2.read_text())
    keys = sorted(ed25519_rfc8032.secret_to_public(bytes.fromhex(s)).hex() for s in doc["operator_secrets"])
    for n, journal in enumerate(doc["journals"], 2):
        records = [json.loads(item["line"]) for item in journal["lines"]]
        starts = [r for r in records if r.get("kind") in ("launch", "format_upgrade") and isinstance(r.get("body"), dict) and r["body"].get("operators") is not None]
        named = starts[0]["body"]["operators"] if starts else None
        ok = named == keys
        fails += not ok
        print(f"{'PASS' if ok else 'FAIL'} journal {n}: its operator keys are the file's two test keys")
        fails += run(Journal(f"journal {n}"), journal["lines"])
    if fails:
        sys.exit(f"{fails} failed")


if __name__ == "__main__":
    main()
