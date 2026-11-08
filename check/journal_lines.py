import hashlib
import json
import sys
from pathlib import Path

LINES = Path(__file__).resolve().parent.parent / "crates" / "fbx-journal" / "tests" / "record_lines.json"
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


def main():
    fails = 0
    hashes = {}
    for i, item in enumerate(json.loads(LINES.read_text())):
        record = json.loads(item["line"])
        checks = {
            "canonical form": canonical(record) == item["line"],
            "hash": hashlib.sha256(item["line"].encode()).hexdigest() == item["hash"],
            "integers within 2^53": all(abs(n) <= LIMIT for n in numbers(record)),
            "fields": set(record) == {"account", "body", "fmt", "gen", "kind", "prev", "seq", "time"},
            "record format 1": type(record.get("fmt")) is int and record.get("fmt") == 1,
        }
        if record["kind"] == "faucet_credit":
            checks["the faucet credits 0.1 BTC in satoshis and 10,000 USDT (record format 1, section 6)"] = record["body"]["credits"] == [
                {"amount": "10000000", "asset": "BTC"},
                {"amount": "10000000000", "asset": "USDT"},
            ]
        if record["kind"] == "balance" and record["body"]["asset"] == "btc":
            checks["a BTC balance is whole lots of 10,000 satoshis"] = all(
                int(record["body"][k]) % 10000 == 0 for k in ("available", "reserved")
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
