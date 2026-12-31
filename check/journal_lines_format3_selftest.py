import copy
import hashlib
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import journal_lines as oracle

SHAPE = json.loads(oracle.LINES_FORMAT_3_SHAPE.read_text())
OPTIONS = json.loads(oracle.LINES_FORMAT_3.read_text())


def journal(name):
    return next(j for j in SHAPE["journals"] if j["name"].startswith(name))["lines"]


def rebuild(records):
    items, prev = [], None
    for number, record in enumerate(records, 1):
        record = copy.deepcopy(record)
        record["seq"] = number
        if prev is not None:
            record["prev"] = prev
            if record["kind"] == "format_upgrade" and "parent_hash" in record["body"]:
                record["body"]["parent_hash"] = prev
        line = oracle.canonical(record)
        prev = hashlib.sha256(line.encode()).hexdigest()
        items.append({"line": line, "hash": prev})
    return items


def records(lines):
    return [json.loads(item["line"]) for item in lines]


def planted(lines, change):
    rows = records(lines)
    change(rows)
    return rebuild(rows)


def seal_version(version):
    def change(rows):
        rows[-1]["body"]["rule_version"] = version
    return change


def start_record_gains(extra):
    def change(rows):
        rows[2]["body"].update(extra)
    return change


def house(value):
    def change(rows):
        rows[2]["body"]["settlement_house"] = value
    return change


def drop_listing(rows):
    del rows[3]


def list_twice(rows):
    rows.insert(4, copy.deepcopy(rows[3]))
    rows[4]["seq"] = rows[3]["seq"] + 1


def listing_tick(rows):
    rows[3]["body"]["tick"] = 1


def listing_for_account(rows):
    rows[3]["account"] = "00000000000000000000000000000001"


def option_in_format_2(rows):
    rows[1]["kind"] = "option_sample"
    rows[1]["body"] = json.loads(OPTIONS["accepted"][0]["line"])["body"]


def seal_rule_3_in_format_2(rows):
    rows[1]["kind"] = "seal"
    rows[1]["body"] = {"book": "BTC-USDT", "commitment": "00" * 32, "reference": None, "rule_version": 3, "scheduled": "2026-11-05T03:00:00.000000Z"}


def tampered_hash(lines):
    lines = copy.deepcopy(lines)
    lines[1]["hash"] = "0" * 64
    return lines


def main():
    fails = 0

    def report(ok, text):
        nonlocal fails
        fails += not ok
        print(f"{'PASS' if ok else 'FAIL'} {text}")

    switched = journal("the state right after the switch")
    listed = journal("ETH is listed inside")
    for name, lines in (("the switch with nothing listed", switched), ("the switch with ETH listed", listed)):
        again = rebuild(records(lines))
        report(oracle.f3_journal_problems(again) == [], f"{name} is accepted after a rebuild, so each planted change below is the only difference")
    cases = [
        ("a BTC/USDT seal naming rule version 2 in format 3", switched, seal_version(2)),
        ("a BTC/USDT seal naming rule version 4", switched, seal_version(4)),
        ("a start record with the retired purpose field", switched, start_record_gains({"purpose": "spot_markets"})),
        ("a start record with an extra field", switched, start_record_gains({"note": "x"})),
        ("a settlement house in the ledger range", switched, house("ff010000000000000000000055534454")),
        ("a settlement house that is not 32 hex digits", switched, house("3")),
        ("ETH-USDT records with no listing", listed, drop_listing),
        ("ETH-USDT listed twice", listed, list_twice),
        ("ETH-USDT listed with another tick", listed, listing_tick),
        ("ETH-USDT listed for an account", listed, listing_for_account),
        ("an option record in the format-2 generation", switched, option_in_format_2),
        ("a seal naming rule version 3 in the format-2 generation", switched, seal_rule_3_in_format_2),
    ]
    for name, lines, change in cases:
        problems = oracle.f3_journal_problems(planted(lines, change))
        report(bool(problems), f"{name} is refused: {'; '.join(problems[:1]) or 'ACCEPTED'}")
    report(bool(oracle.f3_journal_problems(tampered_hash(switched))), "a published hash that is not the line's is refused")
    options = OPTIONS["lines"]
    report(oracle.f3_journal_problems(options) == [], "the option journal of record_lines_format3.json is accepted")
    mutated = planted(options, lambda rows: rows[4]["body"].update({"index_cents": 10**14 + 1}))
    report(bool(oracle.f3_journal_problems(mutated)), "an option listing with an index above the domain is refused")
    shortened = planted(options, lambda rows: rows[3]["body"]["sources"].pop())
    report(bool(oracle.f3_journal_problems(shortened)), "an option sample with one source is refused")
    for path in (oracle.LINES_FORMAT_3, oracle.LINES_FORMAT_3_SHAPE):
        report(oracle.check_format_3(path) == 0, f"check_format_3 passes every vector of {path.name}")
    if fails:
        sys.exit(f"{fails} failed")


if __name__ == "__main__":
    main()
