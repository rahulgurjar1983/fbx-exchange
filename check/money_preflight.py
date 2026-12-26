import hashlib
import json
import re
import sys
from datetime import datetime, timedelta, timezone
from decimal import Decimal, InvalidOperation
from pathlib import Path

PRICE_MAX_AGE = timedelta(minutes=5)
VERIFIED_RUN_MAX_AGE = timedelta(minutes=5)
RECONCILIATION_MIN_SPAN = timedelta(hours=24)
RECONCILIATION_MAX_GAP = timedelta(hours=1, minutes=5)
GAS_UNITS = 111_000
ETH_HOUSE_OK_WEI = 5_000_000_000_000_000
STOP_USD = Decimal(100)
SCALE = Decimal(10) ** 18
CAP_NAMES = ("deposit_day", "day", "exchange_day", "net")
ASSETS = ("BTC", "USDT")
RECONCILIATION_ASSETS = ("BTC", "USDT", "ETH")
V15_CAPS = {"BTC": 50_000, "USDT": 20_000_000}
FUNDING_SLOTS = {
    "btc_house": ("BTC/bitcoin", "BTC"),
    "btc_deposit": ("BTC/bitcoin", "BTC"),
    "usdt_house": ("USDT/ethereum", "USDT"),
    "usdt_deposit": ("USDT/ethereum", "USDT"),
    "eth_house": ("ETH/ethereum", "ETH"),
}
V16_ALLOCATIONS = {
    "btc_house": 30_000,
    "btc_deposit": 30_000,
    "usdt_house": 20_000_000,
    "usdt_deposit": 20_000_000,
    "eth_house": 5_000_000_000_000_000,
}
TIME_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
HEX128 = re.compile(r"^[0-9a-f]{32}$")
FLAGS = {
    "--now": "now",
    "--config": "stack",
    "--journal": "journal",
    "--funding": "funding",
    "--prices-a": "prices_a",
    "--prices-b": "prices_b",
    "--approval": "approval",
    "--go": "go",
    "--rehearsals": "rehearsals",
    "--decisions": "decisions",
    "--verifier": "verifier",
}
INPUT_NAMES = ("stack", "journal", "funding", "prices_a", "prices_b", "approval", "go", "rehearsals", "decisions", "verifier")
USAGE = "usage: money_preflight.py --now <time> --config <stack.json> --journal <journal.json> --funding <funding.json> --prices-a <prices.json> --prices-b <prices.json> --approval <approval.json> --go <go.json> --rehearsals <rehearsals.json> --decisions <decisions.json> --verifier <verifier.json>"


class InputError(Exception):
    pass


def parse_args(args):
    values = {}
    i = 0
    while i < len(args):
        flag = args[i]
        if flag not in FLAGS:
            return None, f"unknown argument {flag!r}"
        name = FLAGS[flag]
        if name in values:
            return None, f"{flag} given twice"
        if i + 1 >= len(args):
            return None, f"{flag} needs a value"
        values[name] = args[i + 1]
        i += 2
    missing = [flag for flag, name in FLAGS.items() if name not in values]
    if missing:
        return None, "missing " + ", ".join(missing)
    return values, None


def parse_time(value, where):
    if not isinstance(value, str) or not TIME_RE.match(value):
        raise InputError(f"{where} is not an RFC 3339 UTC time ending Z")
    try:
        parsed = datetime.fromisoformat(value[:-1] + "+00:00")
    except ValueError as exc:
        raise InputError(f"{where} is not a valid time: {exc}") from exc
    return parsed.astimezone(timezone.utc)


def require_object(value, keys, where):
    if not isinstance(value, dict):
        raise InputError(f"{where} is not a JSON object")
    missing = sorted(set(keys) - set(value))
    extra = sorted(set(value) - set(keys))
    if missing or extra:
        parts = []
        if missing:
            parts.append(f"missing keys {missing}")
        if extra:
            parts.append(f"unknown keys {extra}")
        raise InputError(f"{where} " + "; ".join(parts))
    return value


def expect_bool(value, where):
    if not isinstance(value, bool):
        raise InputError(f"{where} is not a boolean")
    return value


def expect_int(value, where, minimum=0):
    if isinstance(value, bool) or not isinstance(value, int) or value < minimum:
        raise InputError(f"{where} is not an integer at least {minimum}")
    return value


def expect_str(value, where, nonempty=True):
    if not isinstance(value, str) or (nonempty and not value):
        raise InputError(f"{where} is not a non-empty string" if nonempty else f"{where} is not a string")
    return value


def expect_hash(value, where):
    if not isinstance(value, str) or not HEX64.match(value):
        raise InputError(f"{where} is not 64 lowercase hexadecimal digits")
    return value


def expect_generation(value, where):
    if not isinstance(value, str) or not HEX128.match(value):
        raise InputError(f"{where} is not 32 lowercase hexadecimal digits")
    return value


def load_position(value, where):
    require_object(value, ("gen", "seq"), where)
    return {
        "gen": expect_generation(value["gen"], f"{where}.gen"),
        "seq": expect_int(value["seq"], f"{where}.seq", minimum=1),
    }


def funding_terms_hash(funding):
    obj = {"transfer_id": funding["transfer_id"], "transfers": funding["transfers"]}
    text = json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def expect_decimal(value, where):
    if not isinstance(value, str) or not value:
        raise InputError(f"{where} is not a decimal string")
    try:
        parsed = Decimal(value)
    except InvalidOperation as exc:
        raise InputError(f"{where} is not a decimal: {value!r}") from exc
    if not parsed.is_finite() or parsed <= 0:
        raise InputError(f"{where} is not a positive finite decimal: {value!r}")
    return parsed


def load_json(path, where):
    try:
        target = Path(path)
        if not target.is_file():
            raise InputError(f"{where} is missing or not a regular file")
        text = target.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        raise InputError(f"{where} cannot be read: {exc}") from exc
    try:
        data = json.loads(text)
    except json.JSONDecodeError as exc:
        raise InputError(f"{where} is not valid JSON: {exc}") from exc
    if not isinstance(data, dict):
        raise InputError(f"{where} is not a JSON object")
    return data


def load_limits(value, where):
    require_object(value, ASSETS, where)
    out = {}
    for asset in ASSETS:
        item = value[asset]
        require_object(item, CAP_NAMES, f"{where}.{asset}")
        out[asset] = {cap: expect_int(item[cap], f"{where}.{asset}.{cap}") for cap in CAP_NAMES}
    return out


def load_stack(path):
    where = "stack input"
    data = load_json(path, where)
    require_object(data, ("faucet", "certification_liquidity", "certification_key_command", "invite_file_bytes", "quoting_bot", "max_fee_per_gas_wei", "release"), where)
    bot = require_object(data["quoting_bot"], ("configured", "running", "holds_key"), f"{where}.quoting_bot")
    return {
        "faucet": expect_bool(data["faucet"], f"{where}.faucet"),
        "certification_liquidity": expect_bool(data["certification_liquidity"], f"{where}.certification_liquidity"),
        "certification_key_command": expect_str(data["certification_key_command"], f"{where}.certification_key_command", nonempty=False),
        "invite_file_bytes": expect_int(data["invite_file_bytes"], f"{where}.invite_file_bytes"),
        "quoting_bot": {key: expect_bool(bot[key], f"{where}.quoting_bot.{key}") for key in ("configured", "running", "holds_key")},
        "max_fee_per_gas_wei": expect_int(data["max_fee_per_gas_wei"], f"{where}.max_fee_per_gas_wei"),
        "release": expect_str(data["release"], f"{where}.release"),
    }


def load_chain_segments(value, where, generation, last_seq):
    if not isinstance(value, list):
        raise InputError(f"{where} is not a list")
    if not value:
        raise InputError(f"{where} is empty")
    segments = []
    expected_first = 1
    seen = set()
    for index, item in enumerate(value):
        item_where = f"{where}[{index}]"
        require_object(item, ("generation", "first_seq", "last_seq"), item_where)
        gen = expect_generation(item["generation"], f"{item_where}.generation")
        first = expect_int(item["first_seq"], f"{item_where}.first_seq", minimum=1)
        last = expect_int(item["last_seq"], f"{item_where}.last_seq", minimum=1)
        if gen in seen:
            raise InputError(f"{item_where}.generation repeats a preceding segment's")
        seen.add(gen)
        if first != expected_first:
            raise InputError(f"{item_where} starts at {first}, not {expected_first}")
        if last < first:
            raise InputError(f"{item_where} ends at {last}, before its start {first}")
        expected_first = last + 1
        segments.append({"generation": gen, "first_seq": first, "last_seq": last})
    if segments[-1]["generation"] != generation:
        raise InputError(f"{where}'s last segment is not the active generation")
    if segments[-1]["last_seq"] != last_seq:
        raise InputError(f"{where}'s last segment ends at {segments[-1]['last_seq']}, not {last_seq}")
    return segments


def load_reconciliations(value, where):
    if not isinstance(value, list):
        raise InputError(f"{where} is not a list")
    records = []
    for index, item in enumerate(value):
        item_where = f"{where}[{index}]"
        require_object(item, ("time", "clean", "asset", "holdings", "cut", "record"), item_where)
        asset = item["asset"]
        if not isinstance(asset, str) or asset not in RECONCILIATION_ASSETS:
            raise InputError(f"{item_where}.asset is not one of {list(RECONCILIATION_ASSETS)}")
        records.append({
            "time": parse_time(item["time"], f"{item_where}.time"),
            "clean": expect_bool(item["clean"], f"{item_where}.clean"),
            "asset": asset,
            "holdings": expect_int(item["holdings"], f"{item_where}.holdings"),
            "cut": load_position(item["cut"], f"{item_where}.cut"),
            "record": load_position(item["record"], f"{item_where}.record"),
        })
    return records


def load_journal(path):
    where = "journal input"
    data = load_json(path, where)
    require_object(data, ("generation", "launch_hash", "last_seq", "chain_segments", "enrolled_accounts", "launch_limits", "limits_changes", "reconciliations", "current_reconciliations"), where)
    generation = expect_generation(data["generation"], f"{where}.generation")
    launch_hash = expect_hash(data["launch_hash"], f"{where}.launch_hash")
    last_seq = expect_int(data["last_seq"], f"{where}.last_seq", minimum=1)
    chain_segments = load_chain_segments(data["chain_segments"], f"{where}.chain_segments", generation, last_seq)
    accounts = data["enrolled_accounts"]
    if not isinstance(accounts, list):
        raise InputError(f"{where}.enrolled_accounts is not a list")
    checked_accounts = [expect_str(item, f"{where}.enrolled_accounts[{index}]") for index, item in enumerate(accounts)]
    launch_limits = load_limits(data["launch_limits"], f"{where}.launch_limits")
    changes_raw = data["limits_changes"]
    if not isinstance(changes_raw, list):
        raise InputError(f"{where}.limits_changes is not a list")
    changes = []
    previous_seq = 0
    for index, item in enumerate(changes_raw):
        item_where = f"{where}.limits_changes[{index}]"
        require_object(item, ("seq", "limits"), item_where)
        seq = expect_int(item["seq"], f"{item_where}.seq", minimum=1)
        if seq <= previous_seq:
            raise InputError(f"{item_where}.seq is not after the preceding limits_changed")
        previous_seq = seq
        changes.append({"seq": seq, "limits": load_limits(item["limits"], f"{item_where}.limits")})
    reconciliations = load_reconciliations(data["reconciliations"], f"{where}.reconciliations")
    current_reconciliations = load_reconciliations(data["current_reconciliations"], f"{where}.current_reconciliations")
    return {
        "generation": generation,
        "launch_hash": launch_hash,
        "last_seq": last_seq,
        "chain_segments": chain_segments,
        "enrolled_accounts": checked_accounts,
        "launch_limits": launch_limits,
        "limits_changes": changes,
        "reconciliations": reconciliations,
        "current_reconciliations": current_reconciliations,
    }


def load_funding(path):
    where = "funding input"
    data = load_json(path, where)
    require_object(data, ("transfer_id", "transfers"), where)
    raw = require_object(data["transfers"], tuple(FUNDING_SLOTS), f"{where}.transfers")
    transfers = {}
    for slot, (rail, asset) in FUNDING_SLOTS.items():
        item_where = f"{where}.transfers.{slot}"
        item = require_object(raw[slot], ("rail", "asset", "destination", "amount"), item_where)
        got_rail = expect_str(item["rail"], f"{item_where}.rail")
        if got_rail != rail:
            raise InputError(f"{item_where}.rail is {got_rail!r}, not {rail!r}")
        got_asset = expect_str(item["asset"], f"{item_where}.asset")
        if got_asset != asset:
            raise InputError(f"{item_where}.asset is {got_asset!r}, not {asset!r}")
        transfers[slot] = {
            "rail": got_rail,
            "asset": got_asset,
            "destination": expect_str(item["destination"], f"{item_where}.destination"),
            "amount": expect_int(item["amount"], f"{item_where}.amount"),
        }
    return {
        "transfer_id": expect_str(data["transfer_id"], f"{where}.transfer_id"),
        "transfers": transfers,
    }


def load_prices(path, where):
    data = load_json(path, where)
    require_object(data, ("source", "time", "btc_reference", "btc_hour_high", "eth"), where)
    return {
        "source": expect_str(data["source"], f"{where}.source"),
        "time": parse_time(data["time"], f"{where}.time"),
        "btc_reference": expect_decimal(data["btc_reference"], f"{where}.btc_reference"),
        "btc_hour_high": expect_decimal(data["btc_hour_high"], f"{where}.btc_hour_high"),
        "eth": expect_decimal(data["eth"], f"{where}.eth"),
    }


def load_approval(path):
    where = "approval input"
    data = load_json(path, where)
    require_object(data, ("launch_hash", "approved", "time"), where)
    return {
        "launch_hash": expect_hash(data["launch_hash"], f"{where}.launch_hash"),
        "approved": expect_bool(data["approved"], f"{where}.approved"),
        "time": parse_time(data["time"], f"{where}.time"),
    }


def load_go(path):
    where = "go input"
    data = load_json(path, where)
    require_object(data, ("transfer_id", "terms_hash", "launch_hash", "go", "time"), where)
    return {
        "transfer_id": expect_str(data["transfer_id"], f"{where}.transfer_id"),
        "terms_hash": expect_hash(data["terms_hash"], f"{where}.terms_hash"),
        "launch_hash": expect_hash(data["launch_hash"], f"{where}.launch_hash"),
        "go": expect_bool(data["go"], f"{where}.go"),
        "time": parse_time(data["time"], f"{where}.time"),
    }


def load_rehearsals(path):
    where = "rehearsals input"
    data = load_json(path, where)
    require_object(data, ("dress", "recovery"), where)
    out = {}
    for name in ("dress", "recovery"):
        item = require_object(data[name], ("passed", "release", "time"), f"{where}.{name}")
        out[name] = {
            "passed": expect_bool(item["passed"], f"{where}.{name}.passed"),
            "release": expect_str(item["release"], f"{where}.{name}.release"),
            "time": parse_time(item["time"], f"{where}.{name}.time"),
        }
    return out


def load_decisions(path):
    where = "decisions input"
    data = load_json(path, where)
    require_object(data, ("issue_518", "issue_521"), where)
    out = {}
    for name in ("issue_518", "issue_521"):
        item = require_object(data[name], ("closed_by", "reference"), f"{where}.{name}")
        closed_by = item["closed_by"]
        if closed_by is not None and not isinstance(closed_by, str):
            raise InputError(f"{where}.{name}.closed_by is not a string or null")
        reference = item["reference"]
        if not isinstance(reference, str):
            raise InputError(f"{where}.{name}.reference is not a string")
        out[name] = {"closed_by": closed_by, "reference": reference}
    return out


def load_verifier(path):
    where = "verifier input"
    data = load_json(path, where)
    require_object(data, ("generation", "seq", "verified_at"), where)
    return {
        "generation": expect_generation(data["generation"], f"{where}.generation"),
        "seq": expect_int(data["seq"], f"{where}.seq", minimum=1),
        "verified_at": parse_time(data["verified_at"], f"{where}.verified_at"),
    }


LOADERS = {
    "stack": load_stack,
    "journal": load_journal,
    "funding": load_funding,
    "prices_a": lambda path: load_prices(path, "prices-a input"),
    "prices_b": lambda path: load_prices(path, "prices-b input"),
    "approval": load_approval,
    "go": load_go,
    "rehearsals": load_rehearsals,
    "decisions": load_decisions,
    "verifier": load_verifier,
}


def input_error(errors, *names):
    found = [f"{name}: {errors[name]}" for name in names if name in errors]
    return "cannot be judged: " + "; ".join(found) if found else None


def caps_at_or_under(current, previous):
    return all(current[asset][cap] <= previous[asset][cap] for asset in ASSETS for cap in CAP_NAMES)


def caps_equal(current, previous):
    return all(current[asset][cap] == previous[asset][cap] for asset in ASSETS for cap in CAP_NAMES)


def within_v15_caps(limits):
    return all(limits[asset][cap] <= V15_CAPS[asset] for asset in ASSETS for cap in CAP_NAMES)


def check_v21(docs, errors):
    err = input_error(errors, "stack")
    if err:
        return err
    stack = docs["stack"]
    bad = []
    if stack["faucet"]:
        bad.append("the faucet is configured")
    if stack["certification_liquidity"]:
        bad.append("certification liquidity is configured")
    if stack["certification_key_command"] != "":
        bad.append("the certification key command is configured")
    return "; ".join(bad) or None


def check_v22(docs, errors):
    err = input_error(errors, "stack")
    if err:
        return err
    if docs["stack"]["invite_file_bytes"] > 0:
        return f"the invite file is not empty ({docs['stack']['invite_file_bytes']} bytes)"
    return None


def check_v23(docs, errors):
    err = input_error(errors, "stack")
    if err:
        return err
    bot = docs["stack"]["quoting_bot"]
    bad = [key for key in ("configured", "running", "holds_key") if bot[key]]
    return f"the quoting bot is {', '.join(bad)}" if bad else None


def check_v24(docs, errors):
    err = input_error(errors, "journal")
    if err:
        return err
    accounts = docs["journal"]["enrolled_accounts"]
    if len(accounts) != 1:
        return f"the journal holds {len(accounts)} enrolled accounts, not one"
    return None


def check_v25(docs, errors):
    err = input_error(errors, "journal")
    if err:
        return err
    journal = docs["journal"]
    for change in journal["limits_changes"]:
        if change["seq"] > journal["last_seq"]:
            return f"a limits_changed at seq {change['seq']} is beyond the journal head ({journal['last_seq']})"
    previous = journal["launch_limits"]
    narrowing_count = 0
    last_narrowing = False
    for change in journal["limits_changes"]:
        current = change["limits"]
        narrowing = caps_at_or_under(current, previous) and not caps_equal(current, previous)
        if narrowing:
            narrowing_count += 1
        previous = current
        last_narrowing = narrowing
    if narrowing_count == 0:
        return "no narrowing limits_changed is in force"
    if narrowing_count > 1:
        return f"{narrowing_count} narrowing limits_changed records exist, not one"
    if not last_narrowing:
        return "the narrowing limits_changed is not in force"
    if not within_v15_caps(journal["launch_limits"]):
        return "the launch limits are over V15's caps"
    in_force = journal["limits_changes"][-1]["limits"]
    if not within_v15_caps(in_force):
        return "the limits in force are over V15's caps"
    return None


def price_failure(docs, errors):
    err = input_error(errors, "prices_a", "prices_b")
    if err:
        return err
    for name, label in (("prices_a", "prices-a"), ("prices_b", "prices-b")):
        when = docs[name]["time"]
        if when > docs["now"]:
            return f"price source {label} is dated in the future"
        if docs["now"] - when > PRICE_MAX_AGE:
            return f"price source {label} is older than 5 minutes"
    if docs["prices_a"]["source"] == docs["prices_b"]["source"]:
        return f"both price sources name {docs['prices_a']['source']!r}"
    return None


def check_v26(docs, errors):
    err = input_error(errors, "funding")
    if err:
        return err
    funding = docs["funding"]
    transfers = funding["transfers"]
    for slot, ceiling in V16_ALLOCATIONS.items():
        amount = transfers[slot]["amount"]
        if amount > ceiling:
            return f"the planned funding {slot} {amount} passes V16's {ceiling}"
    price_err = price_failure(docs, errors)
    if price_err:
        return f"the planned funding cannot be priced: {price_err}"
    a = docs["prices_a"]
    b = docs["prices_b"]
    btc_price = max(a["btc_reference"], a["btc_hour_high"], b["btc_reference"], b["btc_hour_high"])
    eth_price = max(a["eth"], b["eth"])
    btc_sats = transfers["btc_house"]["amount"] + transfers["btc_deposit"]["amount"]
    usdt_micros = transfers["usdt_house"]["amount"] + transfers["usdt_deposit"]["amount"]
    eth_wei = transfers["eth_house"]["amount"]
    total = Decimal(btc_sats) * btc_price * (Decimal(10) ** 10) + Decimal(usdt_micros) * (Decimal(10) ** 12) + Decimal(eth_wei) * eth_price
    if total > STOP_USD * SCALE:
        return f"the planned funding is priced at US${total / SCALE} over US$100"
    return None


def check_v27(docs, errors):
    err = input_error(errors, "journal", "approval")
    if err:
        return err
    approval = docs["approval"]
    if not approval["approved"]:
        return "the owner's approval is not given"
    if approval["launch_hash"] != docs["journal"]["launch_hash"]:
        return "the approval names another launch hash"
    if approval["time"] > docs["now"]:
        return "the approval is dated in the future"
    return None


def check_v28(docs, errors):
    err = input_error(errors, "decisions")
    if err:
        return err
    decisions = docs["decisions"]
    bad = []
    for name in ("issue_518", "issue_521"):
        item = decisions[name]
        closed = item["closed_by"] in ("merged_change", "owner_decision") and item["reference"].strip() != ""
        if not closed:
            bad.append(name.replace("_", " "))
    return "not closed by a merged change or a recorded owner decision: " + ", ".join(bad) if bad else None


def on_active_chain(segments, position):
    return any(
        segment["generation"] == position["gen"]
        and segment["first_seq"] <= position["seq"] <= segment["last_seq"]
        for segment in segments
    )


def check_reconciliation_records(docs, journal, name, label, zero_funded, current):
    records = journal[name]
    last_seq = journal["last_seq"]
    segments = journal["chain_segments"]
    for item in records:
        if not item["clean"]:
            return f"a {label} reconciliation record is not clean"
        if item["time"] > docs["now"]:
            return f"a {label} reconciliation record is in the future"
        if zero_funded and item["holdings"] != 0:
            return f"a {label} reconciliation for {item['asset']} shows holdings {item['holdings']}, not a zero-funded journal"
        cut = item["cut"]
        record = item["record"]
        if not on_active_chain(segments, cut):
            return f"a {label} reconciliation for {item['asset']} has a cut outside the active chain"
        if not on_active_chain(segments, record):
            return f"a {label} reconciliation for {item['asset']} has a record outside the active chain"
        if record["seq"] > last_seq:
            return f"a {label} reconciliation for {item['asset']} is recorded beyond the journal head ({record['seq']} > {last_seq})"
        if cut["seq"] >= record["seq"]:
            return f"a {label} reconciliation for {item['asset']} has a cut not before its record ({cut['seq']} >= {record['seq']})"
    record_seqs = [item["record"]["seq"] for item in records]
    if len(record_seqs) != len(set(record_seqs)):
        return f"two {label} reconciliation records share a position"
    by_asset = {}
    for item in records:
        by_asset.setdefault(item["asset"], []).append(item)
    for asset in RECONCILIATION_ASSETS:
        items = sorted(by_asset.get(asset, []), key=lambda item: item["time"])
        if not items:
            return f"no {label} reconciliation records exist for {asset}"
        previous = None
        for item in items:
            if previous is not None:
                if item["cut"]["seq"] <= previous["cut"]["seq"]:
                    return f"the {label} reconciliation cuts for {asset} do not advance"
                if item["record"]["seq"] <= previous["record"]["seq"]:
                    return f"the {label} reconciliation record positions for {asset} do not advance"
                if not current:
                    gap = item["time"] - previous["time"]
                    if gap > RECONCILIATION_MAX_GAP:
                        return f"the {label} reconciliation records for {asset} have a gap of {gap} between consecutive records"
            previous = item
        if current:
            if docs["now"] - items[-1]["time"] > RECONCILIATION_MAX_GAP:
                return f"the latest {label} reconciliation for {asset} is older than 1 hour 5 minutes"
        else:
            span = items[-1]["time"] - items[0]["time"]
            if span < RECONCILIATION_MIN_SPAN:
                return f"the {label} reconciliation records for {asset} span {span}, under 24 hours"
    return None


def check_v29(docs, errors):
    err = input_error(errors, "journal")
    if err:
        return err
    journal = docs["journal"]
    reason = check_reconciliation_records(docs, journal, "reconciliations", "historical", True, False)
    if reason:
        return reason
    return check_reconciliation_records(docs, journal, "current_reconciliations", "current", False, True)


def check_v210(docs, errors):
    err = input_error(errors, "funding", "go", "journal")
    if err:
        return err
    go = docs["go"]
    if not go["go"]:
        return "the owner's go is not recorded"
    if go["transfer_id"] != docs["funding"]["transfer_id"]:
        return "the go names another transfer"
    if go["launch_hash"] != docs["journal"]["launch_hash"]:
        return "the go names another launch"
    if go["terms_hash"] != funding_terms_hash(docs["funding"]):
        return "the go names other funding terms"
    if go["time"] > docs["now"]:
        return "the go is dated in the future"
    return None


def check_v211(docs, errors):
    err = input_error(errors, "rehearsals", "stack")
    if err:
        return err
    rehearsals = docs["rehearsals"]
    bad = [name for name in ("dress", "recovery") if not rehearsals[name]["passed"]]
    if bad:
        return "not passed: " + ", ".join(bad)
    other = [name for name in ("dress", "recovery") if rehearsals[name]["release"] != docs["stack"]["release"]]
    if other:
        return "not for this release: " + ", ".join(other)
    future = [name for name in ("dress", "recovery") if rehearsals[name]["time"] > docs["now"]]
    return "dated in the future: " + ", ".join(future) if future else None


def check_v212(docs, errors):
    err = input_error(errors, "journal", "verifier")
    if err:
        return err
    verifier = docs["verifier"]
    if verifier["generation"] != docs["journal"]["generation"]:
        return "the verified run names another generation"
    if verifier["verified_at"] > docs["now"]:
        return "the verified run is dated in the future"
    if docs["now"] - verifier["verified_at"] > VERIFIED_RUN_MAX_AGE:
        return "the verified run is older than 5 minutes"
    if verifier["seq"] < docs["journal"]["last_seq"]:
        return f"the verified run is behind the journal ({verifier['seq']} < {docs['journal']['last_seq']})"
    return None


def check_v163(docs, errors):
    err = input_error(errors, "stack", "funding")
    if err:
        return err
    fee = docs["stack"]["max_fee_per_gas_wei"]
    total = GAS_UNITS * fee
    if total > ETH_HOUSE_OK_WEI:
        return f"111,000 x F = {total} wei passes 0.005 ETH ({ETH_HOUSE_OK_WEI} wei)"
    house = docs["funding"]["transfers"]["eth_house"]["amount"]
    if total > house:
        return f"111,000 x F = {total} wei passes the planned ETH house funding ({house} wei)"
    return None


CHECKS = (
    ("V2.1", check_v21),
    ("V2.2", check_v22),
    ("V2.3", check_v23),
    ("V2.4", check_v24),
    ("V2.5", check_v25),
    ("V2.6", check_v26),
    ("V2.7", check_v27),
    ("V2.8", check_v28),
    ("V2.9", check_v29),
    ("V2.10", check_v210),
    ("V2.11", check_v211),
    ("V2.12", check_v212),
    ("V16.3", check_v163),
)


def main():
    args = sys.argv[1:]
    values, problem = parse_args(args)
    if problem:
        sys.exit(f"FAIL: {USAGE}: {problem}")
    try:
        now = parse_time(values["now"], "--now")
    except InputError as exc:
        sys.exit(f"FAIL: {exc}")
    docs = {"now": now}
    errors = {}
    for name in INPUT_NAMES:
        try:
            docs[name] = LOADERS[name](values[name])
        except InputError as exc:
            errors[name] = str(exc)
            docs[name] = None
    failed = False
    for code, check in CHECKS:
        reason = check(docs, errors)
        if reason:
            failed = True
            print(f"FAIL: {code} {reason}")
    if failed:
        sys.exit(1)
    print("PASS: the money preflight holds: every V2 condition and V16.3's gas budget pass")


if __name__ == "__main__":
    main()
