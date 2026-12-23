import hashlib
import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

FORMAT = "fbx-owners-3"
NO_LIST = "no owners list of the recovered journal"
UUID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")


def digest(owners):
    return hashlib.sha256(json.dumps(owners, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def make(host, journal_head, journal, rows):
    if not re.fullmatch(r"\d+", journal_head.strip()):
        raise ValueError(f"the journal head {journal_head!r} is not a sequence number")
    journal = journal.strip()
    if journal and not re.fullmatch(r"[0-9a-f]{64}", journal):
        raise ValueError(f"the journal's launch hash {journal!r} is not 64 hex characters")
    owners = []
    for line in rows.splitlines():
        if not line.strip():
            continue
        parts = line.split()
        if len(parts) != 3 or not re.fullmatch(r"[0-9a-f]+", parts[0]) or not UUID.fullmatch(parts[1]):
            raise ValueError(f"not an owner row (account identity state): {line!r}")
        owners.append({"account": parts[0], "identity": parts[1], "state": parts[2]})
    owners.sort(key=lambda o: (o["account"], o["identity"]))
    return {"format": FORMAT, "host": host, "journal": journal, "taken_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "journal_head": int(journal_head), "owners": owners, "owners_sha256": digest(owners)}


def parse(text, name, host):
    try:
        doc = json.loads(text)
    except ValueError as e:
        raise ValueError(f"the owners list {name} is not JSON: {e}") from e
    if not isinstance(doc, dict) or doc.get("format") != FORMAT or not isinstance(doc.get("owners"), list) \
            or not isinstance(doc.get("journal_head"), int) or not isinstance(doc.get("taken_at"), str):
        raise ValueError(f"the owners list {name} is not a {FORMAT} list with a journal head")
    if doc.get("host") != host:
        raise ValueError(f"the owners list {name} was taken on {doc.get('host')}, not the fenced host {host}")
    if doc.get("owners_sha256") != digest(doc["owners"]):
        raise ValueError(f"the owners list {name} does not match its own digest: it was changed or cut short")
    for o in doc["owners"]:
        if not isinstance(o, dict) or not re.fullmatch(r"[0-9a-f]+", str(o.get("account"))) or not UUID.fullmatch(str(o.get("identity"))):
            raise ValueError(f"the owners list {name} holds a row that is not an owner: {o!r}")
    return doc


def compare(lists, host, proved, opened, journal):
    accounts, lost = {}, set()
    for line in proved.splitlines():
        parts = line.split()
        if parts[:1] == ["account"] and len(parts) >= 4:
            accounts[parts[1]] = parts[3]
        elif parts[:1] == ["lost-owner"] and len(parts) >= 2:
            lost.add(parts[1])
    lines, problems, docs, others = [], [], [], 0
    for name, text, expected in lists:
        if hashlib.sha256(text.encode()).hexdigest() != expected:
            problems.append(f"the owners list {name} is not the one R1 kept (its sha256 differs from R1's record)")
            continue
        try:
            raw = json.loads(text)
        except ValueError as e:
            problems.append(f"the owners list {name} is not JSON: {e}")
            continue
        if not isinstance(raw, dict) or raw.get("format") not in (FORMAT, "fbx-owners-2") or not isinstance(raw.get("owners"), list):
            problems.append(f"the owners list {name} is not a list these scripts know (format {raw.get('format') if isinstance(raw, dict) else '?'})")
            continue
        if raw.get("host") != host:
            problems.append(f"the owners list {name} was taken on {raw.get('host')}, not the fenced host {host}")
            continue
        if raw.get("owners_sha256") != digest(raw["owners"]):
            problems.append(f"the owners list {name} does not match its own digest: it was changed or cut short")
            continue
        named = None
        if raw.get("format") == FORMAT:
            named = raw.get("journal")
            if not isinstance(named, str) or (named and not re.fullmatch(r"[0-9a-f]{64}", named)):
                problems.append(f"the owners list {name} names no valid journal ({named!r}): a {FORMAT} list names its journal's launch hash, or nothing before the launch")
                continue
            named = named or None
        if named != journal:
            others += 1
            lines.append(f"other-journal {name} journal {named or 'none'} (taken {raw.get('taken_at') if isinstance(raw, dict) else '?'}): left out")
            continue
        try:
            docs.append((name, parse(text, name, host)))
        except ValueError as e:
            problems.append(str(e))
    if problems:
        return lines, problems
    if not docs:
        return lines, [f"{NO_LIST} {journal} ({others} lists of other journals left out)"]
    named_lost, never = {}, set()
    for name, doc in docs:
        listed, states = {}, {}
        for o in doc["owners"]:
            listed.setdefault(o["account"], set()).add(o["identity"])
            states.setdefault(o["account"], set()).add(o.get("state"))
        for account, identities in sorted(listed.items()):
            if account in accounts:
                if accounts[account] not in identities:
                    problems.append(f"{account} was owned by {sorted(identities)} in {name} ({doc['taken_at']}) and is now owned by {accounts[account]}")
            elif account in lost:
                named_lost.setdefault(account, set()).update(identities)
            elif account not in opened and states[account] == {"opening"}:
                never.add(account)
            else:
                problems.append(f"{account} is listed in {name} ({doc['taken_at']}) and the restored journal and key store no longer know it")
        for account, seq in sorted(opened.items()):
            if seq <= doc["journal_head"] and account not in listed:
                problems.append(f"{account} was opened at {seq}, before {name}'s journal head {doc['journal_head']}, and {name} does not list it")
    newest_name, newest = docs[-1]
    newest_listed = {o["account"] for o in newest["owners"]}
    lines += [f"lost-owner-listed {a} identity {' '.join(sorted(i))}" for a, i in sorted(named_lost.items())]
    lines += [f"opening-never-opened {a}: a key-store row still opening, which the journal never opened (prove-accounts ignores it)" for a in sorted(never)]
    unlisted = sorted(set(accounts) - newest_listed)
    lines += [f"unlisted {a} opened after {newest_name} ({newest['taken_at']}, journal head {newest['journal_head']})" for a in unlisted]
    if not problems:
        lines.append(f"PASS owners: {len(accounts) - len(unlisted)} accounts owned as listed in {len(docs)} lists of journal {journal}, the newest {newest_name} at "
                     f"{newest['taken_at']}; {len(unlisted)} opened after it; {len(named_lost)} lost owners they name; {len(never)} rows never opened; "
                     f"{others} lists of other journals left out")
    return lines, problems


def main():
    usage = "usage: owners.py make <host> <journal head file> <journal launch file> <rows file>"
    if len(sys.argv) == 6 and sys.argv[1] == "make":
        try:
            print(json.dumps(make(sys.argv[2], Path(sys.argv[3]).read_text(), Path(sys.argv[4]).read_text(), Path(sys.argv[5]).read_text()), sort_keys=True))
        except ValueError as e:
            sys.exit(f"FAIL {e}")
    else:
        sys.exit(usage)


if __name__ == "__main__":
    main()
