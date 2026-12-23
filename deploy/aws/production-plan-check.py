import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
MODULE = "deploy/aws/terraform/production"
UPDATES = ROOT / MODULE / "updates-allowed.json"
DECLARED = re.compile(r'^(resource|data) "([a-z0-9_]+)" "([a-z0-9_]+)"', re.M)
USAGE = "usage: production-plan-check.py provenance <plan> <record> <account> | actions <plan json>; it never writes a provenance record, production-tf.sh plan does"


def git(*args):
    r = subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True, text=True, timeout=60)
    if r.returncode != 0:
        sys.exit(f"refused: git {' '.join(args)} failed: {r.stderr.strip()}")
    return r.stdout.strip()


def provenance(plan, path, account):
    try:
        saved = json.loads(Path(path).read_text())
    except (OSError, json.JSONDecodeError):
        sys.exit(f"refused: {path} is missing or unreadable; run production-tf.sh plan from this checkout first")
    if git("status", "--porcelain"):
        sys.exit("refused: the checkout has changes; apply only from the clean commit the plan was made at")
    now = {
        "commit": git("rev-parse", "HEAD"),
        "module_tree": git("rev-parse", f"HEAD:{MODULE}"),
        "account": account,
        "plan_sha256": hashlib.sha256(Path(plan).read_bytes()).hexdigest(),
    }
    wrong = sorted(k for k in now if saved.get(k) != now[k]) or sorted(set(saved) ^ set(now))
    if wrong:
        sys.exit(f"refused: the saved plan's record does not match this checkout, caller and plan file in {wrong}; plan again")


def declared():
    found = set()
    for tf in sorted((ROOT / MODULE).glob("*.tf")):
        for kind, rtype, name in DECLARED.findall(tf.read_text()):
            found.add(f"data.{rtype}.{name}" if kind == "data" else f"{rtype}.{name}")
    return found


def allowed_updates():
    try:
        data = json.loads(UPDATES.read_text())
    except (OSError, json.JSONDecodeError):
        sys.exit(f"refused: {UPDATES.relative_to(ROOT)} is missing or not JSON")
    if not isinstance(data, dict) or not all(isinstance(v, list) for v in data.values()):
        sys.exit(f"refused: {UPDATES.relative_to(ROOT)} is not an object of address to attribute lists")
    return {k: set(v) for k, v in data.items()}


def changed(change):
    before = change.get("before") or {}
    after = change.get("after") or {}
    unknown = change.get("after_unknown") or {}
    keys = {k for k in set(before) | set(after) if before.get(k) != after.get(k)}
    return keys | {k for k, v in unknown.items() if v}


def actions(path):
    try:
        plan = json.loads(Path(path).read_text())
    except (OSError, json.JSONDecodeError):
        sys.exit("refused: terraform show -json did not give a plan")
    changes = plan.get("resource_changes")
    if not isinstance(changes, list):
        sys.exit("refused: the plan has no resource_changes list to judge")
    known = declared()
    updates = allowed_updates()
    bad = []
    for entry in changes:
        address = str(entry.get("address", ""))
        bare = re.sub(r"\[[^\]]*\]", "", address)
        change = entry.get("change") or {}
        acts = set(change.get("actions") or [])
        if bare not in known:
            bad.append(f"{address} is not declared in this checkout's module")
        elif acts in ({"create"}, {"read"}, {"no-op"}):
            continue
        elif acts == {"update"}:
            extra = sorted(changed(change) - updates.get(bare, set()))
            if extra:
                bad.append(f"{address} would update {extra}, which updates-allowed.json does not list for it")
        else:
            bad.append(f"{address} {sorted(acts)}: a delete or replace is never applied")
    if bad:
        sys.exit("refused: " + "; ".join(bad))


def main():
    args = sys.argv[1:]
    if len(args) == 4 and args[0] == "provenance":
        provenance(*args[1:])
    elif len(args) == 2 and args[0] == "actions":
        actions(args[1])
    else:
        sys.exit(USAGE)


if __name__ == "__main__":
    main()
