import datetime
import fnmatch
import hashlib
import json
import os
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
import tasks

APPROVALS = "deploy/aws/rollout/approved-stops.json"
APPROVAL_DAYS = 14
APPROVAL_FIELDS = {"stop", "evidence_sha256", "date", "reason", "rehearsal"}
APPROVABLE = re.compile(r"format-switch|launch-terms|record-format(:\w+)?|pilot-settings:\w+|non-additive-migration:\S+|writer-path|approval-rules")
CODEOWNERS_FILES = (".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS")
PR_ENV = "FBX_APPROVAL_PR"
TERMS_SCRIPT = "deploy/aws/launch-terms.sh"
PHASE_FILES = ("deploy/aws/pilot-rollout.sh", "deploy/pilot-cert/rollout.sh")
ENVIRONMENT_FILE = "deploy/aws/ansible/host.yml"
TEST_RAILS = {"BTC/bitcoin-testnet4", "ETH/ethereum-sepolia", "USDT/ethereum-sepolia", "BTC/bitcoin-regtest", "ETH/ethereum-anvil", "USDT/ethereum-anvil"}
PILOT_STAGE = "pilot stage: no owner review"

VERIFIER = "deploy/aws/rollout/approvals.py"
CALLER = "deploy/aws/rollout/auto_input.py"
CALLER_LINE = re.compile(r"\bapprovals\b|\bsettle\b")
OWNED = (APPROVALS, ".github/CODEOWNERS")


def fail(message):
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(2)


def git(*args):
    return tasks.git(ROOT, *args)


def show(rev, path):
    r = git("show", f"{rev}:{path}")
    return r.stdout if r.returncode == 0 else None


def caller_lines(rev):
    return [" ".join(ln.split()) for ln in (show(rev, CALLER) or "").splitlines() if CALLER_LINE.search(ln)]


def rules_change(frm, to):
    if show(frm, VERIFIER) is None:
        return []
    parts = []
    for path in OWNED:
        was, now = code_owners(frm, path), code_owners(to, path)
        if was != now:
            parts.append({"kind": "owners", "path": path, "was": was, "now": now})
    if show(frm, VERIFIER) != show(to, VERIFIER):
        text = show(to, VERIFIER)
        parts.append({"kind": "file", "path": VERIFIER, "sha256": hashlib.sha256(text.encode()).hexdigest() if text is not None else None})
    old, new = caller_lines(frm), caller_lines(to)
    if Counter(old) != Counter(new):
        parts.append({"kind": "lines", "removed": sorted((Counter(old) - Counter(new)).elements()), "added": sorted((Counter(new) - Counter(old)).elements())})
    return parts


def canon(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def digest(name, parts):
    return hashlib.sha256(canon({"stop": name, "evidence": sorted(parts, key=canon)}).encode()).hexdigest()


def approvals_at(rev):
    text = show(rev, APPROVALS)
    if text is None:
        return []
    try:
        found = json.loads(text)
    except ValueError as e:
        fail(f"{APPROVALS} at {rev} is not JSON: {e}")
    if not isinstance(found, list):
        fail(f"{APPROVALS} at {rev} is not a list")
    return found


def valid_entry(entry):
    if not isinstance(entry, dict) or set(entry) != APPROVAL_FIELDS or any(not isinstance(v, str) or not v.strip() for v in entry.values()):
        return None
    try:
        day = datetime.date.fromisoformat(entry["date"])
    except ValueError:
        return None
    if not APPROVABLE.fullmatch(entry["stop"]) or not re.fullmatch(r"[0-9a-f]{64}", entry["evidence_sha256"]) or "\n" in entry["reason"]:
        return None
    return day


class Unreviewed(Exception):
    pass


def gh_answer(path, paginate=False):
    command = ["gh", "api", path] + (["--paginate", "--jq", ".[] | tojson"] if paginate else [])
    try:
        r = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    except OSError as e:
        raise Unreviewed(f"could not run gh: {e.strerror}")
    if r.returncode != 0:
        raise Unreviewed(f"gh api {path} failed (exit {r.returncode}): {' '.join(r.stderr.split())[:200]}")
    try:
        return [json.loads(ln) for ln in r.stdout.splitlines() if ln.strip()] if paginate else json.loads(r.stdout)
    except ValueError:
        raise Unreviewed(f"the gh api {path} answer is not JSON")


def code_owners(rev, path=APPROVALS):
    for where in CODEOWNERS_FILES:
        text = show(rev, where)
        if text is None:
            continue
        owners = []
        for line in text.splitlines():
            words = line.split("#")[0].split()
            if len(words) > 1 and fnmatch.fnmatch(path, words[0].lstrip("/").rstrip("/") + ("/*" if words[0].endswith("/") else "")):
                owners = [w[1:].lower() for w in words[1:] if w.startswith("@") and "/" not in w]
        return owners
    return []


def entry_commit(frm, to, entry):
    r = git("log", "--reverse", "--format=%H", f"{frm}..{to}", "--", APPROVALS)
    if r.returncode != 0:
        raise Unreviewed(f"git log {frm}..{to} failed: {r.stderr.strip()}")
    for sha in r.stdout.split():
        try:
            held = json.loads(show(sha, APPROVALS) or "[]")
        except ValueError:
            continue
        if canon(entry) in {canon(e) for e in held}:
            return sha
    raise Unreviewed(f"no commit in {frm}..{to} adds the approval")


def review_problem(frm, to, entry):
    try:
        owners = code_owners(frm)
        if not owners:
            raise Unreviewed(f"{frm} names no code owner for {APPROVALS}, so no review can approve it")
        number = os.environ.get(PR_ENV, "")
        if number:
            if not re.fullmatch(r"[0-9]+", number):
                raise Unreviewed(f"{PR_ENV} is not a pull request number")
        else:
            sha = entry_commit(frm, to, entry)
            found = [p for p in gh_answer(f"repos/{{owner}}/{{repo}}/commits/{sha}/pulls", True)
                     if isinstance(p, dict) and p.get("merged_at") and (p.get("base") or {}).get("ref") == "main"]
            if len(found) != 1:
                raise Unreviewed(f"no merged pull request into main (or more than one) holds the commit {sha[:12]} that adds the approval")
            number = str(found[0]["number"])
        pull = gh_answer(f"repos/{{owner}}/{{repo}}/pulls/{number}")
        author, head = pull["user"]["login"].lower(), pull["head"]["sha"]
        if os.environ.get(PR_ENV):
            if head != to:
                raise Unreviewed(f"the head {head[:12]} of pull request {number} is not the range head {to[:12]}")
        elif not pull.get("merged_at"):
            raise Unreviewed(f"pull request {number} is not merged")
        latest = {}
        for item in gh_answer(f"repos/{{owner}}/{{repo}}/pulls/{number}/reviews", True):
            if item["state"] in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"):
                latest[item["user"]["login"].lower()] = item
        reasons = []
        for login, item in sorted(latest.items()):
            if item["state"] != "APPROVED":
                reasons.append(f"the last review of {login} is {item['state']}")
            elif item["commit_id"] != head:
                reasons.append(f"{login} approved an older commit than the head commit {head[:12]}")
            elif login == author:
                reasons.append(f"{login} is the author of the pull request")
            elif login not in owners:
                reasons.append(f"{login} is not a code owner of {APPROVALS}")
            else:
                return None
        raise Unreviewed("no approving review counts: " + ("; ".join(reasons) or "no approving review"))
    except Unreviewed as e:
        return str(e)
    except (KeyError, TypeError, AttributeError):
        return "an answer of the GitHub API has an unexpected shape"


def pilot_stage(rev):
    terms = show(rev, TERMS_SCRIPT) or ""
    faucet = re.search(r'"faucet_assets":\s*\[([^\]]*)\]', terms)
    if not faucet or not re.search(r'"[^"]+"', faucet.group(1)):
        return False
    if any(rail not in TEST_RAILS for rail in re.findall(r'"rail":\s*"([^"]*)"', terms)):
        return False
    phases = [v for path in PHASE_FILES for v in re.findall(r"\bFBX_PILOT_PHASE=(\S+)", show(rev, path) or "")]
    environments = re.findall(r"\bFBX_ENVIRONMENT=(\S+)", show(rev, ENVIRONMENT_FILE) or "")
    return bool(phases) and bool(environments) and set(phases) == {"certification"} and set(environments) == {"certification"}


def annotate(stops, name, text):
    stops[:] = [(n, f"{d}; {text}" if n == name else d) for n, d in stops]


def settle(frm, to, stops):
    held, before = approvals_at(to), {canon(e) for e in approvals_at(frm)}
    r = git("show", "-s", "--format=%cs", to)
    if r.returncode != 0:
        fail(f"git show {to} failed: {r.stderr.strip()}")
    when = datetime.date.fromisoformat(r.stdout.strip())
    present = {name: digest(name, list(parts.values())) for name, parts in stops.evidence.items() if APPROVABLE.fullmatch(name) and any(n == name for n, _ in stops)}
    approved, notes = set(), []
    stage = pilot_stage(to)
    for entry in held:
        day = valid_entry(entry)
        new = canon(entry) not in before
        if day is None:
            if new:
                stops.append(("approval-invalid", f"an entry in {APPROVALS} is not one of {sorted(APPROVAL_FIELDS)} with an approvable stop name, a 64-hex hash and an ISO date: {canon(entry)[:200]}"))
            continue
        name, sha = entry["stop"], entry["evidence_sha256"]
        matched = present.get(name) == sha
        if matched and new:
            if -1 <= (when - day).days <= APPROVAL_DAYS:
                why = None if stage else review_problem(frm, to, entry)
                if why:
                    stops.append(("approval-not-reviewed", f"the approval of {name} has no code owner's review: {why}"))
                    continue
                approved.add(name)
                notes.append((f"approved-stop {name}", f"{' '.join(entry['reason'].split())} (approved {entry['date']}){f' ({PILOT_STAGE})' if stage else ''}"))
            else:
                annotate(stops, name, f"its approval dated {entry['date']} is outside the {APPROVAL_DAYS} days an approval lasts")
            continue
        if matched:
            annotate(stops, name, f"its approval dated {entry['date']} was already in the last release and approves nothing again")
        if new:
            stops.append(("approval-without-change", f"the approval of {name} ({sha[:12]}) is added but the range holds no stop {name} with that evidence hash"))
        else:
            notes.append(("unused approval", f"{name} {sha[:12]} dated {entry['date']} matches nothing new in this range; remove it"))
    stops[:] = [(n, d) for n, d in stops if n not in approved]
    return notes


