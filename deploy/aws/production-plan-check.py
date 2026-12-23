import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
MODULE = "deploy/aws/terraform/production"
ALLOWED = ({"create"}, {"read"}, {"no-op"})
USAGE = "usage: production-plan-check.py record|provenance <plan> <record> <account> | actions <plan json>"


def git(*args):
    r = subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True, text=True, timeout=60)
    if r.returncode != 0:
        sys.exit(f"refused: git {' '.join(args)} failed: {r.stderr.strip()}")
    return r.stdout.strip()


def facts(plan, account):
    return {
        "commit": git("rev-parse", "HEAD"),
        "module_tree": git("rev-parse", f"HEAD:{MODULE}"),
        "account": account,
        "plan_sha256": hashlib.sha256(Path(plan).read_bytes()).hexdigest(),
    }


def record(plan, path, account):
    if git("status", "--porcelain"):
        sys.exit("refused: the checkout has changes, so the plan cannot be bound to a commit")
    data = json.dumps(facts(plan, account), sort_keys=True) + "\n"
    work = Path(f"{path}.new")
    fd = os.open(work, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(data)
    os.replace(work, path)


def provenance(plan, path, account):
    try:
        saved = json.loads(Path(path).read_text())
    except (OSError, json.JSONDecodeError):
        sys.exit(f"refused: {path} is missing or unreadable; run production-tf.sh plan from this checkout first")
    if git("status", "--porcelain"):
        sys.exit("refused: the checkout has changes; apply only from the clean commit the plan was made at")
    now = facts(plan, account)
    wrong = [k for k in sorted(now) if saved.get(k) != now[k]]
    if wrong or set(saved) != set(now):
        sys.exit(f"refused: the saved plan's record does not match this checkout, caller and plan file in {wrong or sorted(set(saved) ^ set(now))}; plan again")


def actions(path):
    try:
        plan = json.loads(Path(path).read_text())
    except (OSError, json.JSONDecodeError):
        sys.exit("refused: terraform show -json did not give a plan")
    declared = {r.get("type") for r in ((plan.get("configuration") or {}).get("root_module") or {}).get("resources", [])}
    changes = plan.get("resource_changes")
    if not isinstance(changes, list):
        sys.exit("refused: the plan has no resource_changes list to judge")
    bad = []
    for change in changes:
        acts = set((change.get("change") or {}).get("actions") or [])
        if acts not in ALLOWED:
            bad.append(f"{change.get('address')} {sorted(acts)}")
        elif change.get("type") not in declared:
            bad.append(f"{change.get('address')} is a type the module does not declare")
    if bad:
        sys.exit("refused: a first apply only creates what the module declares; the plan would " + "; ".join(bad))


def main():
    args = sys.argv[1:]
    if len(args) == 4 and args[0] == "record":
        record(*args[1:])
    elif len(args) == 4 and args[0] == "provenance":
        provenance(*args[1:])
    elif len(args) == 2 and args[0] == "actions":
        actions(args[1])
    else:
        sys.exit(USAGE)


if __name__ == "__main__":
    main()
