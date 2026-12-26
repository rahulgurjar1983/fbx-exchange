import copy
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
PREFLIGHT = HERE / "money_preflight.py"
NOW = "2026-12-26T12:00:00Z"
HASH = "ab" * 32
GEN = "11" * 16
OTHER_GEN = "22" * 16
OTHER_HASH = "cd" * 32
RELEASE = "release-1"
GAS_BUDGET_WEI = 5_000_000_000_000_000
MAX_F = GAS_BUDGET_WEI // 111_000
FAIL_CODE = re.compile(r"^FAIL: (V2\.\d+|V16\.3) ", re.M)
INPUTS = [
    ("stack.json", "--config"),
    ("journal.json", "--journal"),
    ("funding.json", "--funding"),
    ("prices-a.json", "--prices-a"),
    ("prices-b.json", "--prices-b"),
    ("approval.json", "--approval"),
    ("go.json", "--go"),
    ("rehearsals.json", "--rehearsals"),
    ("decisions.json", "--decisions"),
    ("verifier.json", "--verifier"),
]

LAUNCH_LIMITS = {
    "BTC": {"deposit_day": 50000, "day": 50000, "exchange_day": 50000, "net": 50000},
    "USDT": {"deposit_day": 20000000, "day": 20000000, "exchange_day": 20000000, "net": 20000000},
}
NARROWED_LIMITS = {
    "BTC": {"deposit_day": 40000, "day": 40000, "exchange_day": 40000, "net": 40000},
    "USDT": {"deposit_day": 20000000, "day": 20000000, "exchange_day": 20000000, "net": 20000000},
}

FUNDING_KEYS = (
    "btc_deposit_sat",
    "btc_house_sat",
    "eth_house_wei",
    "transfer_id",
    "usdt_deposit_micros",
    "usdt_house_micros",
)
FUNDING = {
    "transfer_id": "funding-1",
    "btc_house_sat": 30000,
    "btc_deposit_sat": 30000,
    "usdt_house_micros": 20000000,
    "usdt_deposit_micros": 20000000,
    "eth_house_wei": 5000000000000000,
}


def terms_hash(funding):
    obj = {key: funding[key] for key in FUNDING_KEYS}
    return hashlib.sha256(
        json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    ).hexdigest()


def reconciliations():
    start = datetime(2026, 12, 25, 11, 0, tzinfo=timezone.utc)
    records = []
    for asset in ("BTC", "USDT", "ETH"):
        for hour in range(25):
            when = start + timedelta(hours=hour)
            records.append({
                "time": when.strftime("%Y-%m-%dT%H:%M:%SZ"),
                "clean": True,
                "asset": asset,
                "holdings": 0,
                "cut": {"gen": GEN, "seq": 100},
            })
    return records


BASELINE = {
    "stack.json": {
        "faucet": False,
        "certification_liquidity": False,
        "certification_key_command": "",
        "invite_file_bytes": 0,
        "quoting_bot": {"configured": False, "running": False, "holds_key": False},
        "max_fee_per_gas_wei": 20_000_000_000,
        "release": RELEASE,
    },
    "journal.json": {
        "generation": GEN,
        "launch_hash": HASH,
        "last_seq": 100,
        "enrolled_accounts": ["owner-1"],
        "launch_limits": LAUNCH_LIMITS,
        "limits_changes": [{"seq": 12, "limits": NARROWED_LIMITS}],
        "reconciliations": reconciliations(),
    },
    "funding.json": FUNDING,
    "prices-a.json": {
        "source": "source-a",
        "time": "2026-12-26T11:59:00Z",
        "btc_reference": "48000.00",
        "btc_hour_high": "48100.00",
        "eth": "1600.00",
    },
    "prices-b.json": {
        "source": "source-b",
        "time": "2026-12-26T11:58:30Z",
        "btc_reference": "47950.00",
        "btc_hour_high": "48050.00",
        "eth": "1595.00",
    },
    "approval.json": {"launch_hash": HASH, "approved": True, "time": "2026-12-26T00:00:00Z"},
    "go.json": {
        "transfer_id": "funding-1",
        "terms_hash": terms_hash(FUNDING),
        "launch_hash": HASH,
        "go": True,
        "time": "2026-12-26T11:59:00Z",
    },
    "rehearsals.json": {
        "dress": {"passed": True, "time": "2026-12-20T00:00:00Z", "release": RELEASE},
        "recovery": {"passed": True, "time": "2026-12-21T00:00:00Z", "release": RELEASE},
    },
    "decisions.json": {
        "issue_518": {"closed_by": "merged_change", "reference": "PR #530"},
        "issue_521": {"closed_by": "owner_decision", "reference": "owner note 2026-12-20"},
    },
    "verifier.json": {"generation": GEN, "seq": 100, "verified_at": "2026-12-26T11:58:00Z"},
}


def edit(fn):
    return ("edit", fn)


def remove():
    return ("remove", None)


def raw(text):
    return ("raw", text)


def directory():
    return ("dir", None)


def change(**values):
    return edit(lambda d: d.update(values))


def run_variant(filename, action):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for name, doc in BASELINE.items():
            if name != filename:
                (root / name).write_text(json.dumps(doc) + "\n")
        path = root / filename
        kind, payload = action
        if kind == "edit":
            doc = copy.deepcopy(BASELINE[filename])
            payload(doc)
            if doc == BASELINE[filename]:
                return 2, "FAIL the variant changes nothing"
            path.write_text(json.dumps(doc) + "\n")
        elif kind == "raw":
            path.write_text(payload)
        elif kind == "dir":
            path.mkdir()
        if not PREFLIGHT.is_file():
            return 127, f"FAIL: {PREFLIGHT.relative_to(HERE.parent)} is missing\n"
        args = [sys.executable, "-I", str(PREFLIGHT), "--now", NOW]
        for name, flag in INPUTS:
            args += [flag, str(root / name)]
        env = {"PATH": "/usr/bin:/usr/local/bin:/home/oem/.local/bin:/bin:/usr/sbin:/sbin", "LANG": "C.UTF-8"}
        r = subprocess.run(args, capture_output=True, text=True, timeout=60, env=env)
        return r.returncode, r.stdout + r.stderr


def two_narrowings(doc):
    doc["limits_changes"].append({"seq": 13, "limits": {
        "BTC": {"deposit_day": 10000, "day": 10000, "exchange_day": 10000, "net": 10000},
        "USDT": {"deposit_day": 5000000, "day": 5000000, "exchange_day": 5000000, "net": 5000000},
    }})


def restoring_after_narrowing(doc):
    doc["limits_changes"].append({"seq": 13, "limits": copy.deepcopy(LAUNCH_LIMITS)})


ABOVE_V15_LAUNCH_LIMITS = {
    "BTC": {"deposit_day": 5000000, "day": 5000000, "exchange_day": 5000000, "net": 5000000},
    "USDT": {"deposit_day": 2000000000, "day": 2000000000, "exchange_day": 2000000000, "net": 2000000000},
}


def raised_then_narrowed_above_v15(doc):
    raised = {
        "BTC": {"deposit_day": 80000, "day": 80000, "exchange_day": 80000, "net": 80000},
        "USDT": {"deposit_day": 30000000, "day": 30000000, "exchange_day": 30000000, "net": 30000000},
    }
    above = {
        "BTC": {"deposit_day": 79000, "day": 79000, "exchange_day": 79000, "net": 79000},
        "USDT": {"deposit_day": 29000000, "day": 29000000, "exchange_day": 29000000, "net": 29000000},
    }
    doc["limits_changes"] = [{"seq": 12, "limits": raised}, {"seq": 13, "limits": above}]


def set_path(path, value):
    def apply(doc):
        cur = doc
        for key in path[:-1]:
            cur = cur[key]
        cur[path[-1]] = value
    return apply


def push_in(path, value):
    def apply(doc):
        cur = doc
        for key in path[:-1]:
            cur = cur[key]
        cur[path[-1]].append(value)
    return apply


def with_reconciliations(transform):
    def apply(doc):
        doc["reconciliations"] = transform(doc["reconciliations"])
    return apply


def set_reconciliation(index, key, value):
    def apply(doc):
        doc["reconciliations"][index][key] = value
    return apply


def set_cut(index, key, value):
    def apply(doc):
        doc["reconciliations"][index]["cut"][key] = value
    return apply


def bitcoin_only(records):
    return [item for item in records if item["asset"] == "BTC"]


def only_one_reconciliation(records):
    return [item for item in records if item["asset"] == "BTC"][:1]


def drop_one_btc_record(records):
    positions = [index for index, item in enumerate(records) if item["asset"] == "BTC"]
    index = positions[len(positions) // 2]
    return records[:index] + records[index + 1:]


def shift_btc(records, delta):
    shifted = []
    for item in records:
        copy_item = copy.deepcopy(item)
        if copy_item["asset"] == "BTC":
            when = datetime.fromisoformat(copy_item["time"].replace("Z", "+00:00")) + delta
            copy_item["time"] = when.strftime("%Y-%m-%dT%H:%M:%SZ")
        shifted.append(copy_item)
    return shifted


CASES = [
    ("the_money_preflight_refuses_the_faucet", [
        ("faucet configured", "stack.json", change(faucet=True), {"V2.1"}),
        ("certification liquidity configured", "stack.json", change(certification_liquidity=True), {"V2.1"}),
        ("certification key command configured", "stack.json", change(certification_key_command="fetch-key"), {"V2.1"}),
    ]),
    ("the_money_preflight_refuses_an_invite", [
        ("one byte in the invite file", "stack.json", change(invite_file_bytes=1), {"V2.2"}),
        ("a populated invite file", "stack.json", change(invite_file_bytes=120), {"V2.2"}),
    ]),
    ("the_money_preflight_refuses_the_bot", [
        ("bot configured", "stack.json", change(quoting_bot={"configured": True, "running": False, "holds_key": False}), {"V2.3"}),
        ("bot running", "stack.json", change(quoting_bot={"configured": False, "running": True, "holds_key": False}), {"V2.3"}),
        ("bot holds a key", "stack.json", change(quoting_bot={"configured": False, "running": False, "holds_key": True}), {"V2.3"}),
    ]),
    ("the_money_preflight_refuses_a_second_enrolment", [
        ("a second enrolled account", "journal.json", edit(push_in(["enrolled_accounts"], "owner-2")), {"V2.4"}),
    ]),
    ("the_money_preflight_refuses_unnarrowed_caps", [
        ("no narrowing limits_changed", "journal.json", change(limits_changes=[]), {"V2.5"}),
        ("more than one narrowing", "journal.json", edit(two_narrowings), {"V2.5"}),
        ("the narrowing restored by a later change", "journal.json", edit(restoring_after_narrowing), {"V2.5"}),
        ("launch caps above the V15 caps", "journal.json", change(launch_limits=copy.deepcopy(ABOVE_V15_LAUNCH_LIMITS)), {"V2.5"}),
        ("caps raised then narrowed above the V15 caps", "journal.json", edit(raised_then_narrowed_above_v15), {"V2.5"}),
        ("a narrowing beyond the journal head", "journal.json",
         edit(set_path(["limits_changes", 0, "seq"], 101)), {"V2.5"}),
    ]),
    ("the_money_preflight_refuses_funding_priced_over_the_stop", [
        ("a higher BTC reference price", "prices-a.json", change(btc_reference="100000.00"), {"V2.6"}),
        ("a higher ETH price", "prices-b.json", change(eth="50000.00"), {"V2.6"}),
        ("more planned BTC", "funding.json", change(btc_house_sat=60000, btc_deposit_sat=60000), {"V2.6", "V2.10"}),
        ("ETH funding at twice the 0.005 ETH maximum", "funding.json",
         change(eth_house_wei=10_000_000_000_000_000), {"V2.6", "V2.10"}),
        ("more BTC house than V16's 30,000 sat", "funding.json",
         change(btc_house_sat=30001), {"V2.6", "V2.10"}),
        ("more BTC deposit than V16's 30,000 sat", "funding.json",
         change(btc_deposit_sat=30001), {"V2.6", "V2.10"}),
        ("more USDT house than V16's 20 USDT", "funding.json",
         change(usdt_house_micros=20_000_001), {"V2.6", "V2.10"}),
        ("more USDT deposit than V16's 20 USDT", "funding.json",
         change(usdt_deposit_micros=20_000_001), {"V2.6", "V2.10"}),
    ]),
    ("the_money_preflight_refuses_an_unpriced_funding", [
        ("a stale price", "prices-a.json", change(time="2026-12-26T11:54:59Z"), {"V2.6"}),
        ("one source missing", "prices-b.json", remove(), {"V2.6"}),
        ("a price in the future", "prices-b.json", change(time="2026-12-26T12:00:01Z"), {"V2.6"}),
        ("a price that is not a decimal", "prices-a.json", change(eth="not-a-decimal"), {"V2.6"}),
        ("both price inputs name the same source", "prices-b.json", change(source="source-a"), {"V2.6"}),
    ]),
    ("the_money_preflight_refuses_a_stale_or_behind_verified_run", [
        ("the verified run missing", "verifier.json", remove(), {"V2.12"}),
        ("a stale verified run", "verifier.json", change(verified_at="2026-12-26T11:54:59Z"), {"V2.12"}),
        ("a verified run in the future", "verifier.json", change(verified_at="2026-12-26T12:00:01Z"), {"V2.12"}),
        ("a verified run behind the journal", "verifier.json", change(seq=99), {"V2.12"}),
        ("a fresh verified run from an abandoned generation", "verifier.json",
         change(generation=OTHER_GEN, seq=105), {"V2.12"}),
    ]),
    ("the_money_preflight_refuses_without_both_rehearsals_passed", [
        ("the dress rehearsal not passed", "rehearsals.json", edit(set_path(["dress", "passed"], False)), {"V2.11"}),
        ("the recovery rehearsal not passed", "rehearsals.json", edit(set_path(["recovery", "passed"], False)), {"V2.11"}),
        ("the dress rehearsal record missing", "rehearsals.json", edit(lambda d: d.pop("dress")), {"V2.11"}),
        ("the recovery rehearsal record missing", "rehearsals.json", edit(lambda d: d.pop("recovery")), {"V2.11"}),
        ("the dress rehearsal dated in the future", "rehearsals.json",
         edit(set_path(["dress", "time"], "2026-12-26T12:00:01Z")), {"V2.11"}),
        ("the recovery rehearsal dated in the future", "rehearsals.json",
         edit(set_path(["recovery", "time"], "2026-12-26T12:00:01Z")), {"V2.11"}),
        ("the stack replaced after the rehearsals", "stack.json", change(release="release-2"), {"V2.11"}),
        ("the dress rehearsal for another release", "rehearsals.json",
         edit(set_path(["dress", "release"], "release-0")), {"V2.11"}),
        ("the recovery rehearsal for another release", "rehearsals.json",
         edit(set_path(["recovery", "release"], "release-0")), {"V2.11"}),
    ]),
    ("the_money_preflight_refuses_without_the_owners_go_for_that_transfer", [
        ("the go record missing", "go.json", remove(), {"V2.10"}),
        ("the go recorded as not given", "go.json", change(go=False), {"V2.10"}),
        ("a go for another transfer", "go.json", change(transfer_id="funding-2"), {"V2.10"}),
        ("a go dated in the future", "go.json", change(time="2026-12-26T12:00:01Z"), {"V2.10"}),
        ("the funding terms changed after the go", "funding.json",
         change(btc_house_sat=29000, btc_deposit_sat=29000), {"V2.10"}),
        ("a go naming other funding terms", "go.json", change(terms_hash=OTHER_HASH), {"V2.10"}),
        ("a go for another launch", "go.json", change(launch_hash=OTHER_HASH), {"V2.10"}),
    ]),
    ("the_money_preflight_requires_the_owners_approval", [
        ("the approval missing", "approval.json", remove(), {"V2.7"}),
        ("the approval not given", "approval.json", change(approved=False), {"V2.7"}),
        ("an approval naming another launch hash", "approval.json", change(launch_hash="cd" * 32), {"V2.7"}),
        ("an approval dated in the future", "approval.json", change(time="2026-12-26T12:00:01Z"), {"V2.7"}),
    ]),
    ("the_money_preflight_refuses_when_f_passes_the_gas_budget", [
        ("F at 46 gwei", "stack.json", change(max_fee_per_gas_wei=46_000_000_000), {"V16.3"}),
        ("F one wei above the budget", "stack.json", change(max_fee_per_gas_wei=MAX_F + 1), {"V16.3"}),
        ("the planned ETH house one wei short of 111,000 x F", "funding.json",
         change(eth_house_wei=2_219_999_999_999_999), {"V16.3", "V2.10"}),
    ]),
    ("the_money_preflight_refuses_while_issues_518_or_521_are_open", [
        ("issue 518 open", "decisions.json", edit(set_path(["issue_518", "closed_by"], None)), {"V2.8"}),
        ("issue 521 open", "decisions.json", edit(set_path(["issue_521", "closed_by"], "open")), {"V2.8"}),
        ("issue 521 with no reference", "decisions.json", edit(set_path(["issue_521", "reference"], "")), {"V2.8"}),
    ]),
    ("the_money_preflight_refuses_without_24_hours_of_clean_reconciliation", [
        ("only one reconciliation", "journal.json",
         edit(with_reconciliations(only_one_reconciliation)), {"V2.9"}),
        ("Ethereum reconciliation never ran", "journal.json",
         edit(with_reconciliations(bitcoin_only)), {"V2.9"}),
        ("the daemon was offline between two reconciliations", "journal.json",
         edit(with_reconciliations(drop_one_btc_record)), {"V2.9"}),
        ("the latest reconciliation is over an hour old", "journal.json",
         edit(with_reconciliations(lambda records: shift_btc(records, timedelta(hours=-2)))), {"V2.9"}),
        ("23 hours 59 minutes 59 seconds of records", "journal.json",
         edit(set_reconciliation(24, "time", "2026-12-26T10:59:59Z")), {"V2.9"}),
        ("one reconciliation not clean", "journal.json",
         edit(set_reconciliation(0, "clean", False)), {"V2.9"}),
        ("a reconciliation showing holdings", "journal.json",
         edit(set_reconciliation(0, "holdings", 1)), {"V2.9"}),
        ("a reconciliation in another generation", "journal.json",
         edit(set_cut(0, "gen", OTHER_GEN)), {"V2.9"}),
        ("a reconciliation cut beyond the journal head", "journal.json",
         edit(set_cut(0, "seq", 101)), {"V2.9"}),
        ("a reconciliation cut going backwards", "journal.json",
         edit(set_cut(1, "seq", 99)), {"V2.9"}),
        ("a reconciliation in the future", "journal.json",
         edit(set_reconciliation(0, "time", "2026-12-26T12:00:01Z")), {"V2.9"}),
    ]),
    ("the_money_preflight_refuses_a_missing_or_unreadable_input", [
        ("the verifier input missing", "verifier.json", remove(), {"V2.12"}),
        ("the verifier input unreadable", "verifier.json", directory(), {"V2.12"}),
        ("malformed JSON in a price source", "prices-b.json", raw("{not json"), {"V2.6"}),
        ("an extra key in the approval", "approval.json", change(unexpected=True), {"V2.7"}),
        ("a malformed verifier generation", "verifier.json", change(generation="not-a-generation"), {"V2.12"}),
    ]),
]

PASS_CASES = [
    ("the passing baseline", "stack.json", ("keep", None)),
    ("F at the largest value the gas budget covers", "stack.json",
     edit(lambda d: d.update(max_fee_per_gas_wei=MAX_F))),
]


def main():
    fails = []
    for name, variants in CASES:
        bad = []
        for description, filename, action, expected in variants:
            if action[0] == "keep":
                continue
            rc, out = run_variant(filename, action)
            got = set(FAIL_CODE.findall(out))
            if rc != 1 or got != expected:
                bad.append(f"{description}: exit {rc}, FAIL codes {sorted(got)}, expected {sorted(expected)}: {out[-400:]}")
        if bad:
            fails.append(name)
            print(f"FAIL {name}: " + "; ".join(bad))
        else:
            print(f"PASS {name}: {len(variants)} variant(s) refused with the expected condition")
    name = "the_money_preflight_passes_when_every_condition_holds"
    bad = []
    for description, filename, action in PASS_CASES:
        if action[0] == "keep":
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                for fname, doc in BASELINE.items():
                    (root / fname).write_text(json.dumps(doc) + "\n")
                if not PREFLIGHT.is_file():
                    bad.append(f"{description}: {PREFLIGHT.relative_to(HERE.parent)} is missing")
                    continue
                args = [sys.executable, "-I", str(PREFLIGHT), "--now", NOW]
                for fname, flag in INPUTS:
                    args += [flag, str(root / fname)]
                env = {"PATH": "/usr/bin:/usr/local/bin:/home/oem/.local/bin:/bin:/usr/sbin:/sbin", "LANG": "C.UTF-8"}
                r = subprocess.run(args, capture_output=True, text=True, timeout=60, env=env)
                rc, out = r.returncode, r.stdout + r.stderr
        else:
            rc, out = run_variant(filename, action)
        if rc != 0 or FAIL_CODE.search(out) or not any(line.startswith("PASS:") for line in out.splitlines()):
            bad.append(f"{description}: exit {rc}: {out[-400:]}")
    if bad:
        fails.append(name)
        print(f"FAIL {name}: " + "; ".join(bad))
    else:
        print(f"PASS {name}: the baseline and F at {MAX_F} wei pass")
    if fails:
        sys.exit(1)


if __name__ == "__main__":
    main()
