import hashlib
import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

FORMAT = "fbx-owners-1"
UUID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")


def digest(owners):
    return hashlib.sha256(json.dumps(owners, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def make(host, rows):
    owners = []
    for line in rows.splitlines():
        if not line.strip():
            continue
        parts = line.split()
        if len(parts) != 3 or not re.fullmatch(r"[0-9a-f]+", parts[0]) or not UUID.fullmatch(parts[1]):
            raise ValueError(f"not an owner row (account identity state): {line!r}")
        owners.append({"account": parts[0], "identity": parts[1], "state": parts[2]})
    if not owners:
        raise ValueError("the key store holds no owner; no list is written")
    owners.sort(key=lambda o: (o["account"], o["identity"]))
    return {"format": FORMAT, "host": host, "taken_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "owners": owners, "owners_sha256": digest(owners)}


def key_host(key):
    m = re.fullmatch(r"owners/(.+)-\d{8}T\d{6}Z\.json", key)
    if not m:
        raise ValueError(f"{key} is not an owners list key (owners/<host>-<YYYYMMDDTHHMMSSZ>.json)")
    return m.group(1)


def compare(text, key, proved):
    problems, lines = [], []
    try:
        doc = json.loads(text)
    except ValueError as e:
        return [], [f"the owners list {key} is not JSON: {e}"]
    try:
        host = key_host(key)
    except ValueError as e:
        return [], [str(e)]
    if not isinstance(doc, dict) or doc.get("format") != FORMAT or not isinstance(doc.get("owners"), list):
        return [], [f"the owners list {key} is not a {FORMAT} list"]
    if doc.get("host") != host:
        problems.append(f"the owners list {key} was taken on {doc.get('host')}, not the old host {host}")
    if doc.get("owners_sha256") != digest(doc["owners"]):
        problems.append(f"the owners list {key} does not match its own digest: it was changed or cut short")
    if problems:
        return [], problems
    accounts, lost = {}, set()
    for line in proved.splitlines():
        parts = line.split()
        if parts[:1] == ["account"] and len(parts) >= 4:
            accounts[parts[1]] = parts[3]
        elif parts[:1] == ["lost-owner"] and len(parts) >= 2:
            lost.add(parts[1])
    listed = {}
    for o in doc["owners"]:
        listed.setdefault(o["account"], set()).add(o["identity"])
    same = 0
    for account, identities in sorted(listed.items()):
        if account in accounts:
            if accounts[account] in identities:
                same += 1
            else:
                problems.append(f"{account} was owned by {sorted(identities)} at {doc['taken_at']} and is now owned by {accounts[account]}")
        elif account in lost:
            lines.append(f"lost-owner-listed {account} identity {' '.join(sorted(identities))}")
        else:
            problems.append(f"{account} was listed at {doc['taken_at']} and the restored journal and key store no longer know it")
    unlisted = sorted(set(accounts) - set(listed))
    lines += [f"unlisted {a} opened after the list of {doc['taken_at']}" for a in unlisted]
    if not problems:
        lines.append(f"PASS owners: {same} accounts owned as listed in {key} at {doc['taken_at']}, {len(unlisted)} opened after it, "
                     f"{sum(1 for l in lines if l.startswith('lost-owner-listed'))} lost owners it names")
    return lines, problems


def main():
    usage = "usage: owners.py make <host> <rows file> | compare <list file> <list key> <prove-accounts output file>"
    if len(sys.argv) == 4 and sys.argv[1] == "make":
        try:
            print(json.dumps(make(sys.argv[2], Path(sys.argv[3]).read_text()), sort_keys=True))
        except ValueError as e:
            sys.exit(f"FAIL {e}")
    elif len(sys.argv) == 5 and sys.argv[1] == "compare":
        lines, problems = compare(Path(sys.argv[2]).read_text(), sys.argv[3], Path(sys.argv[4]).read_text())
        for line in lines:
            print(line)
        for p in problems:
            print(f"FAIL {p}")
        sys.exit(1 if problems else 0)
    else:
        sys.exit(usage)


if __name__ == "__main__":
    main()
