import json
import sys


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: house_funded.py <txid>, journal lines on stdin")
    txid = sys.argv[1]
    found = False
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        line = json.loads(raw)
        if line.get("kind") == "house_funded" and ((line.get("body") or {}).get("identity") or {}).get("txid") == txid:
            found = True
    print("yes" if found else "no")


if __name__ == "__main__":
    main()
