import hashlib
import json
import sys
from pathlib import Path

LINES = Path(__file__).resolve().parent.parent / "crates" / "fbx-journal" / "tests" / "record_lines.json"
VECTORS = LINES.parent / "seal_commitment.json"
COMMITMENTS = {v["commitment"] for v in json.loads(VECTORS.read_text())}
LIMIT = 2**53 - 1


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
NO_BOOK = {"launch", "clock_sample", "region_loss_recovery", "account_opened", "faucet_credit", "cancel_all", "rotation", "snapshot"}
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


def main():
    fails = 0
    hashes = {}
    launches = {}
    for i, item in enumerate(json.loads(LINES.read_text())):
        record = json.loads(item["line"])
        checks = {
            "canonical form": canonical(record) == item["line"],
            "hash": hashlib.sha256(item["line"].encode()).hexdigest() == item["hash"],
            "integers within 2^53": all(abs(n) <= LIMIT for n in numbers(record)),
            "fields": set(record) == {"account", "body", "fmt", "gen", "kind", "prev", "seq", "time"},
            "record format 1": type(record.get("fmt")) is int and record.get("fmt") == 1,
        }
        if record["kind"] == "launch":
            checks["the launch lists format 1's assets (record format 1, section 3)"] = record["body"] == {
                "assets": [{"asset": "BTC", "scale": 8}, {"asset": "USDT", "scale": 6}],
                "rule_version": 1,
            }
        if record["kind"] == "book_listed":
            checks["the listing has exactly section 5's values"] = record["body"] == LISTING
            checks["the listing comes right after the launch"] = record["seq"] == 2 and launches.get(record["gen"]) == 1
        if record["kind"] == "launch":
            launches[record["gen"]] = record["seq"]
        if record["kind"] == "outcome":
            e = record["body"].get("clock_error_ns")
            checks["an outcome carries its clock's error, 0 to 2^53 - 1 (Records 7)"] = type(e) is int and 0 <= e <= LIMIT
        if record["kind"] == "faucet_credit":
            checks["the faucet credits 0.1 BTC in satoshis and 10,000 USDT (record format 1, section 6)"] = record["body"]["credits"] == [
                {"amount": "10000000", "asset": "BTC"},
                {"amount": "10000000000", "asset": "USDT"},
            ]
        if record["kind"] == "seal":
            checks["a seal's commitment is one of the published fbx-seal-v3 vectors' C (record format 1, section 7)"] = record["body"]["commitment"] in COMMITMENTS
        if record["kind"] in BOOK_KINDS:
            checks["a record about the book names it (record format 1, section 4)"] = record["body"].get("book") == "BTC-USDT"
        if record["kind"] == "balance":
            checks["a balance names its asset by id and its book or null (sections 3 and 6)"] = record["body"]["asset"] in ("BTC", "USDT") and record["body"]["book"] in (None, "BTC-USDT")
        if record["kind"] in NO_BOOK:
            checks["a record about no book has no book field"] = "book" not in record["body"]
        if record["kind"] == "balance" and record["body"]["asset"] == "BTC":
            checks["a BTC balance is whole lots of 10,000 satoshis"] = all(
                int(record["body"][k]) % 10000 == 0 for k in ("available", "reserved")
            )
        if record["kind"] == "snapshot":
            body = record["body"]
            checks["a snapshot names encoding 1, 2 or 3 and covers the record before it (record format 1, sections 2 and 8)"] = (
                body["format"] in (1, 2, 3) and (body["covers_gen"], body["covers_seq"]) == (record["gen"], record["seq"] - 1)
            )
        if record["kind"] == "region_loss_recovery":
            body = record["body"]
            checks["recovery chains from its parent"] = record["prev"] == body["parent_hash"] == hashes.get((body["parent_gen"], body["parent_seq"]))
            checks["recovery continues the parent's numbers"] = record["seq"] == body["parent_seq"] + 1
        elif record["seq"] > 1:
            checks["chains from the record before"] = record["prev"] == hashes.get((record["gen"], record["seq"] - 1))
        else:
            checks["launch has a zero prev"] = record["prev"] == "0" * 64
        hashes[(record["gen"], record["seq"])] = item["hash"]
        for name, ok in checks.items():
            fails += not ok
            print(f"{'PASS' if ok else 'FAIL'} line {i + 1} ({record['kind']}): {name}")
    if fails:
        sys.exit(f"{fails} failed")


if __name__ == "__main__":
    main()
