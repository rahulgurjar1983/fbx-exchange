import json
import sys


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: house_balance.py <house address> <rail>, journal lines on stdin")
    address, rail = sys.argv[1:3]
    ledger, available = None, 0
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        line = json.loads(raw)
        body = line.get("body") or {}
        if line.get("kind") == "house_address" and body.get("rail") == rail and body.get("address") == address:
            ledger = line.get("account")
        elif ledger is not None and line.get("kind") == "balance" and line.get("account") == ledger:
            available = int(body["available"])
    if ledger is None:
        sys.exit(f"the journal holds no house_address {address} on {rail}")
    print(available)


if __name__ == "__main__":
    main()
