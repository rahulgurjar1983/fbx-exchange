import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SCRIPT = ROOT / "deploy" / "aws" / "auto-deploy.sh"
EVIDENCE_SH = HERE / "ci_release_evidence.sh"
WORKFLOW = ROOT / ".github" / "workflows" / "deploy-pilot.yml"
CI = ROOT / ".github" / "workflows" / "ci.yml"
PIN = re.compile(r"actions/checkout@[0-9a-f]{40}")
ROLLOUT_ID = re.compile(r"auto-[0-9]{8}-[0-9]{6}-([0-9a-f]{8})")
TOOLS = ["awk", "bash", "chmod", "cp", "cut", "date", "dirname", "env", "git", "grep", "head", "mkdir", "mktemp", "paste", "python3", "rm", "sed", "tail", "tee", "tr"]
IDENT = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid",
         "GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": "gc.auto", "GIT_CONFIG_VALUE_0": "0", "GIT_CONFIG_KEY_1": "maintenance.auto", "GIT_CONFIG_VALUE_1": "false"}


def stamp(n):
    return (datetime(2026, 12, 25, tzinfo=timezone.utc) + timedelta(seconds=n)).strftime("%Y-%m-%dT%H:%M:%SZ")

FAKE_GH = """#!{python} -I
import json, os, re, subprocess, sys, time
from datetime import datetime, timedelta, timezone
from urllib.parse import parse_qs, urlsplit
path = os.path.join(os.environ["FAKE"], "gh.json")
st = json.load(open(path))
st.setdefault("labels", ["deploy-halt", "infra-drift"])
st.setdefault("login", "github-actions[bot]")
def stamp(n):
    return (datetime(2026, 12, 25, tzinfo=timezone.utc) + timedelta(seconds=n)).strftime("%Y-%m-%dT%H:%M:%SZ")
args = sys.argv[1:]
st["calls"].append(args)
def save():
    json.dump(st, open(path, "w"))
def die(msg):
    save()
    print(msg, file=sys.stderr)
    sys.exit(1)
def flags(rest, allowed, most, boolean=()):
    pos, opts, i = [], {{}}, 0
    while i < len(rest):
        a = rest[i]
        if a.startswith("-"):
            if a in boolean:
                opts[a] = True
                i += 1
            elif a not in allowed:
                die(f"unknown flag: {{a}}")
            elif i + 1 >= len(rest):
                die(f"flag needs an argument: {{a}}")
            else:
                opts[allowed[a]] = rest[i + 1]
                i += 2
        else:
            pos.append(a)
            i += 1
    if len(pos) > most:
        die(f"accepts at most {{most}} arg(s), received {{len(pos)}}")
    return pos, opts
def deployment(n):
    for d in st["deployments"]:
        if d["id"] == n:
            return d
    die("HTTP 404: Not Found")
if os.path.exists(os.path.join(os.environ["FAKE"], "gh-down")):
    die("HTTP 502: Server Error")
if args[:2] == ["issue", "list"]:
    pos, o = flags(args[2:], {{"--label": "label", "-l": "label", "--state": "state", "-s": "state", "--json": "json", "--limit": "limit", "-L": "limit"}}, 0)
    state = o.get("state", "open")
    fields = o.get("json", "").split(",")
    if state not in ("open", "closed", "all") or not o.get("json") or not set(fields) <= {{"number", "title", "body", "labels", "state"}}:
        die("invalid --state or --json")
    rows = [dict(i, state=i["state"].upper()) for i in st["issues"] if ("label" not in o or o["label"] in i["labels"]) and state in ("all", i["state"])]
    save()
    shown = lambda i, f: [{{"id": "LA_" + n, "name": n, "description": "", "color": "ededed"}} for n in i[f]] if f == "labels" else i[f]
    print(json.dumps([{{f: shown(i, f) for f in fields}} for i in rows][: int(o.get("limit", "30"))]))
elif args[:2] == ["issue", "create"]:
    pos, o = flags(args[2:], {{"--label": "label", "-l": "label", "--title": "title", "-t": "title", "--body-file": "body", "-F": "body"}}, 0)
    if os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-issue-create")):
        die("HTTP 502: Server Error")
    if "title" not in o or "body" not in o:
        die("must provide `--title` and `--body` (or `--fill`) when not running interactively")
    n = len(st["issues"]) + 1
    st["issues"].append({{"number": n, "title": o["title"], "body": open(o["body"]).read(), "labels": [o["label"]] if "label" in o else [], "state": "open", "comments": []}})
    save()
    print(f"https://github.com/owner/repo/issues/{{n}}")
elif args[:2] == ["issue", "close"]:
    pos, o = flags(args[2:], {{"--comment": "comment", "-c": "comment", "--reason": "reason", "-r": "reason"}}, 1)
    found = [i for i in st["issues"] if pos and str(i["number"]) == pos[0]]
    if not found:
        die("could not resolve to an issue")
    found[0]["state"] = "closed"
    if "comment" in o:
        found[0]["comments"].append({{"user": {{"login": st.get("login", "github-actions[bot]"), "type": "Bot"}}, "body": o["comment"],
                                       "created_at": stamp(len(found[0]["comments"]))}})
    save()
elif args[:2] == ["issue", "comment"]:
    pos, o = flags(args[2:], {{"--body": "body", "-b": "body", "--body-file": "file", "-F": "file"}}, 1)
    found = [i for i in st["issues"] if pos and str(i["number"]) == pos[0]]
    if not found:
        die("could not resolve to an issue")
    if ("body" in o) == ("file" in o):
        die("specify exactly one of --body or --body-file")
    text = open(o["file"]).read() if "file" in o else o["body"]
    found[0]["comments"].append({{"user": {{"login": st.get("login", "github-actions[bot]"), "type": "Bot"}}, "body": text,
                                   "created_at": stamp(len(found[0]["comments"]))}})
    save()
    print(f"https://github.com/owner/repo/issues/{{found[0]['number']}}#issuecomment-{{len(found[0]['comments'])}}")
elif args[:2] == ["issue", "edit"]:
    pos, o = flags(args[2:], {{"--add-label": "add", "--remove-label": "remove"}}, 1)
    found = [i for i in st["issues"] if pos and str(i["number"]) == pos[0]]
    if not found:
        die("could not resolve to an issue")
    if not o:
        die("specify properties to edit when not running interactively")
    for name in o.values():
        if name not in st["labels"]:
            die(f"'{{name}}' not found")
    if "add" in o and o["add"] not in found[0]["labels"]:
        found[0]["labels"].append(o["add"])
    if "remove" in o and o["remove"] in found[0]["labels"]:
        found[0]["labels"].remove(o["remove"])
    save()
    print(f"https://github.com/owner/repo/issues/{{found[0]['number']}}")
elif args[:2] == ["label", "create"]:
    if os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-label-create")):
        die("HTTP 502: Server Error")
    pos, o = flags(args[2:], {{"--color": "color", "-c": "color", "--description": "description", "-d": "description"}}, 1, ("--force", "-f"))
    if not pos:
        die("label create takes one name")
    if pos[0] in st["labels"] and not (o.get("--force") or o.get("-f")):
        die(f'label with name "{{pos[0]}}" already exists; use `--force` to update its color and description')
    if pos[0] not in st["labels"]:
        st["labels"].append(pos[0])
    save()
elif args[:2] == ["workflow", "run"]:
    pos, o = flags(args[2:], {{"--ref": "ref", "-r": "ref"}}, 1)
    if pos != ["upgrade-snapshots.yml"]:
        die(f"could not find any workflows named {{pos}}")
    st["dispatches"].append({{"workflow": pos[0], "ref": o.get("ref")}})
    st["runs"].append({{"id": 7000 + len(st["runs"]), "workflow": pos[0], "head_sha": st["main"], "status": "queued", "conclusion": None, "event": "workflow_dispatch"}})
    save()
elif args[:1] == ["api"]:
    pos, o = flags(args[1:], {{"-X": "method", "--method": "method", "--input": "input", "-q": "jq", "--jq": "jq", "-f": "field", "--field": "field", "-F": "rawfield", "--raw-field": "rawfield"}}, 1, ("--paginate",))
    if pos == ["user"] or pos == ["graphql"]:
        die("HTTP 403: Resource not accessible by integration (the workflow token is an installation token)")
    prefix = "repos/{{owner}}/{{repo}}/"
    if len(pos) != 1 or not pos[0].startswith(prefix):
        die(f"HTTP 404: Not Found ({{pos}})")
    method = o.get("method", "GET")
    u = urlsplit(pos[0][len(prefix):])
    q = {{k: v[0] for k, v in parse_qs(u.query).items()}}
    parts = u.path.split("/")
    body = json.load(open(o["input"])) if "input" in o else None
    if method == "GET" and parts == ["deployments"] and set(q) == {{"environment", "per_page", "page"}} and q["environment"] in ("pilot", "plan-acceptance") and q["per_page"] == "100":
        if q["environment"] == "plan-acceptance" and os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-accept-list")):
            die("HTTP 502: Server Error")
        n = int(q["page"])
        rows = [d for d in reversed(st["deployments"]) if d["environment"] == q["environment"]]
        save()
        print(json.dumps([{{k: v for k, v in d.items() if k != "statuses"}} for d in rows[(n - 1) * 100 : n * 100]]))
    elif method == "GET" and len(parts) == 3 and parts[0] == "deployments" and parts[2] == "statuses" and q == {{"per_page": "100"}}:
        d = deployment(int(parts[1]))
        save()
        print(json.dumps(list(reversed(d["statuses"]))))
    elif method == "POST" and parts == ["deployments"] and not q:
        env = body.get("environment")
        if not re.fullmatch(r"[0-9a-f]{{40}}", str(body.get("ref"))) or env not in ("pilot", "plan-acceptance") or body.get("required_contexts") != [] or body.get("auto_merge") is not False:
            die(f"HTTP 422: the deployment is not for one commit in pilot or plan-acceptance with no required contexts and no auto merge: {{body}}")
        if env == "plan-acceptance":
            p = body.get("payload")
            if not isinstance(p, dict) or isinstance(p.get("plan"), bool) or not isinstance(p.get("plan"), int) or not isinstance(p.get("stops"), str) \
                    or not re.fullmatch(r"[A-Za-z0-9:,._-]+", p["stops"]) or not isinstance(p.get("head"), str) or not re.fullmatch(r"[0-9a-f]{{40}}", p["head"]) \
                    or body.get("task") != "plan-acceptance" or not isinstance(body.get("description"), str):
                die(f"HTTP 422: the plan acceptance deployment is not for one plan, its stops and head: {{body}}")
            if os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-accept-deploy")):
                die("HTTP 502: Server Error")
        d = {{"id": 500 + len(st["deployments"]), "sha": body["ref"], "ref": body["ref"], "environment": env, "task": body.get("task", "deploy"),
             "description": body.get("description"), "payload": body.get("payload", {{}}), "statuses": []}}
        st["deployments"].append(d)
        save()
        print(json.dumps({{k: v for k, v in d.items() if k != "statuses"}}))
    elif method == "POST" and len(parts) == 3 and parts[0] == "deployments" and parts[2] == "statuses" and not q:
        d = deployment(int(parts[1]))
        if body.get("state") not in ("error", "failure", "inactive", "in_progress", "queued", "pending", "success") or len(body.get("description") or "") > 140:
            die(f"HTTP 422: {{body}}")
        if os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-" + body["state"])):
            die("HTTP 502: Server Error")
        d["statuses"].append(body)
        save()
        print(json.dumps(body))
    elif method == "GET" and len(parts) == 4 and parts[:2] == ["actions", "workflows"] and parts[3] == "runs" and q.get("per_page") == "100" and set(q) <= {{"head_sha", "branch", "status", "per_page"}}:
        rows = [dict({{"path": f".github/workflows/{{parts[2]}}", "head_branch": "main", "created_at": "2026-12-25T00:00:00Z", "event": "push"}}, **r) for r in st["runs"] if r["workflow"] == parts[2]]
        rows = [r for r in reversed(rows) if all(r.get(k) == q[k] for k in ("head_sha", "status") if k in q) and ("branch" not in q or r["head_branch"] == q["branch"])]
        save()
        print(json.dumps({{"total_count": len(rows), "workflow_runs": rows}}))
    elif method == "GET" and len(parts) == 4 and parts[:2] == ["actions", "runs"] and parts[3] == "jobs" and q == {{"per_page": "100"}}:
        jobs = st.get("jobs", {{}}).get(parts[2], [])
        save()
        print(json.dumps({{"total_count": len(jobs), "jobs": jobs}}))
    elif method == "GET" and len(parts) == 3 and parts[0] == "check-runs" and parts[2] == "annotations" and q == {{"per_page": "100"}}:
        notes = st.get("notes", {{}}).get(parts[1], [])
        save()
        print(json.dumps(notes))
    elif method == "GET" and len(parts) == 2 and parts[0] == "compare" and "..." in parts[1] and not q:
        origin = os.environ["FAKE_ORIGIN"]
        def sha(ref):
            r = subprocess.run(["git", "-C", origin, "rev-parse", "--verify", "--quiet", ref + "^{{commit}}"], capture_output=True, text=True)
            if r.returncode != 0:
                die(f"HTTP 404: No commit found for {{ref}}")
            return r.stdout.strip()
        base, head = (sha(x) for x in parts[1].split("..."))
        anc = lambda a, b: subprocess.run(["git", "-C", origin, "merge-base", "--is-ancestor", a, b]).returncode == 0
        status = "identical" if base == head else "ahead" if anc(base, head) else "behind" if anc(head, base) else "diverged"
        names = subprocess.run(["git", "-C", origin, "diff", "--no-renames", "--name-only", base, head], capture_output=True, text=True, check=True).stdout.split()
        save()
        print(json.dumps({{"status": status, "files": [{{"filename": n, "status": "modified"}} for n in names]}}))
    elif method == "GET" and len(parts) == 3 and parts[0] == "issues" and parts[1].isdigit() and parts[2] == "comments" and set(q) <= {{"per_page", "page"}}:
        if os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-comments")):
            die("HTTP 502: Server Error")
        n = int(parts[1])
        issue = next((i for i in st["issues"] if i["number"] == n), None)
        if issue is None:
            die("HTTP 404: Not Found")
        per = int(q.get("per_page", "30"))
        comments = issue.get("comments", [])
        pages = [comments[i:i + per] for i in range(0, len(comments), per)] or [[]]
        if not o.get("--paginate"):
            pages = pages[:1]
        save()
        print("\\n".join(json.dumps(p) for p in pages))
    else:
        die(f"HTTP 404: Not Found ({{method}} {{pos[0]}})")
else:
    die(f"unknown command {{args}}")
"""

STANDIN = """import json, os, re, subprocess, sys, time
from pathlib import Path
fake = Path(os.environ["FAKE"])
root = Path(__file__).resolve().parent.parent.parent
tool, args = sys.argv[1], sys.argv[2:]
def git(*a):
    return subprocess.run(["git", "-C", str(root), *a], capture_output=True, text=True).stdout.strip()
seen = {"tool": tool, "argv": args, "cwd": os.getcwd(), "head": git("rev-parse", "HEAD"), "dirty": git("status", "--porcelain"),
        "release": os.environ.get("FBX_PILOT_RELEASE"), "profile": os.environ.get("AWS_PROFILE"), "agent": "SSH_AUTH_SOCK" in os.environ}
if tool == "pilot-rollout.sh" and len(args) == 3 and args[1] == "runs":
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", args[0]) or not re.fullmatch(r"[0-9a-f]{40}", args[2]):
        sys.exit("usage: deploy/aws/pilot-rollout.sh <rollout id> runs <commit>")
    seen["tool"] = "pilot-rollout.sh runs"
    with open(fake / "calls.jsonl", "a") as f:
        f.write(json.dumps(seen) + "\\n")
    with open(fake / "order", "a") as f:
        f.write("runs\\n")
    said = fake / "runs-out"
    print(said.read_text() if said.exists() else f"RUNS the host runs {args[2]}'s images", flush=True)
    sys.exit(int((fake / "runs-rc").read_text()) if (fake / "runs-rc").exists() else 0)
if tool == "pilot-rollout.sh" and args[1:] == ["page-state"]:
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", args[0]):
        sys.exit("the rollout id is lower-case letters, digits and dashes, at most 40")
    seen["tool"] = "pilot-rollout.sh page-state"
    with open(fake / "calls.jsonl", "a") as f:
        f.write(json.dumps(seen) + "\\n")
    said = fake / "page-state-out"
    print(said.read_text() if said.exists() else "PAGE none", flush=True)
    sys.exit(int((fake / "page-state-rc").read_text()) if (fake / "page-state-rc").exists() else 0)
if tool == "pilot-rollout.sh" and args[1:] == ["idle"]:
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", args[0]):
        sys.exit("the rollout id is lower-case letters, digits and dashes, at most 40")
    seen["tool"] = "pilot-rollout.sh idle"
    with open(fake / "calls.jsonl", "a") as f:
        f.write(json.dumps(seen) + "\\n")
    said = fake / "idle-out"
    print(said.read_text() if said.exists() else "IDLE the box is idle and the longest path ends before 10:30 in Sydney", flush=True)
    sys.exit(int((fake / "idle-rc").read_text()) if (fake / "idle-rc").exists() else 0)
if tool == "pilot-rollout.sh":
    if len(args) not in (4, 5) or args[1] != "all" or (len(args) == 5 and args[4] != "--wait"):
        sys.exit("usage: deploy/aws/pilot-rollout.sh <rollout id> ... | all <commit> <input file> [--wait]")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", args[0]):
        sys.exit("the rollout id is lower-case letters, digits and dashes, at most 40")
    if not re.fullmatch(r"[0-9a-f]{40}", args[2]):
        sys.exit(f"FAIL all: {args[2]} is not a full 40-hex commit")
    if not Path(args[3]).is_file():
        sys.exit(f"FAIL all: the input file {args[3]} is not acceptable")
    seen["input"] = json.loads(Path(args[3]).read_text())
else:
    if len(args) != 1:
        sys.exit("usage: deploy/aws/page-release.sh <commit>")
with open(fake / "calls.jsonl", "a") as f:
    f.write(json.dumps(seen) + "\\n")
name = tool.split(".")[0]
if name == "pilot-rollout" and (fake / "pilot-rollout-kill-tee").exists():
    log = os.path.join(os.environ["FBX_DEPLOY_LOGS"], args[0] + ".log")
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            argv = [a.decode(errors="replace") for a in open(f"/proc/{d}/cmdline", "rb").read().split(b"\\0")[:-1]]
        except OSError:
            continue
        if len(argv) == 3 and os.path.basename(argv[0]) == "tee" and argv[1:] == ["-a", log]:
            os.kill(int(d), 9)
    sys.exit(0)
if (fake / f"{name}-hold").exists():
    (fake / f"{name}-started").write_text("")
    time.sleep(300)
if (fake / f"{name}-out").exists():
    print((fake / f"{name}-out").read_text(), end="", flush=True)
sys.exit(int((fake / f"{name}-rc").read_text()) if (fake / f"{name}-rc").exists() else 0)
"""

FAKE_EVIDENCE = """import json, os, re, sys
from pathlib import Path
fake = Path(os.environ["FAKE"])
args = sys.argv[1:]
with open(fake / "evidence-calls.jsonl", "a") as f:
    f.write(json.dumps(args) + "\\n")
with open(fake / "order", "a") as f:
    f.write("evidence " + (args[0] if args and args[0] in ("needs-snapshots", "page") else "gate") + "\\n")
sha = re.compile(r"[0-9a-f]{40}")
if len(args) == 4 and args[0] == "page" and all(sha.fullmatch(a) for a in args[1:]):
    p = fake / "page-evidence"
    said = p.read_text().strip() if p.exists() else "yes"
    print(said + ": the stand-in's page answer")
    sys.exit({"yes": 0, "no": 1, "full": 3}[said])
if len(args) == 3 and args[0] == "needs-snapshots" and all(sha.fullmatch(a) for a in args[1:]):
    p = fake / "needs"
    print(p.read_text().strip() if p.exists() else "no no journal or snapshot format path changed")
    sys.exit(0)
if len(args) == 1 and sha.fullmatch(args[0]):
    p = fake / "evidence"
    yes = (p.read_text().strip() if p.exists() else "yes") == "yes"
    print(("yes: " if yes else "no: ") + "the stand-in's answer")
    sys.exit(0 if yes else 1)
print("usage: ci_release_evidence.sh <40-hex commit sha> | needs-snapshots <from> <to>", file=sys.stderr)
sys.exit(2)
"""

FAKE_AUTO_INPUT = """import json, os, re, sys
from pathlib import Path
fake = Path(os.environ["FAKE"])
args = sys.argv[1:]
with open(fake / "auto-input-calls.jsonl", "a") as f:
    f.write(json.dumps(args) + "\\n")
with open(fake / "order", "a") as f:
    f.write("auto_input\\n")
sha = re.compile(r"[0-9a-f]{40}")
rest, ok = args[3:], len(args) >= 3 and bool(sha.fullmatch(args[0])) and bool(sha.fullmatch(args[1]))
while ok and rest:
    if rest[0] == "--accept" and len(rest) >= 2 and rest[1]:
        rest = rest[2:]
    elif rest[0] == "--page-live":
        rest = rest[1:]
    else:
        ok = False
if not ok:
    print("usage: auto_input.py <from-commit> <to-commit> <out-file> [--accept <name>,<name>...] [--page-live]", file=sys.stderr)
    sys.exit(2)
Path(args[2]).write_text(json.dumps({"from": args[0], "expected_changed_tasks": [], "expected_migrations": {"journal": [], "identity": []},
                                     "expected_new_settings": [], "expected_changed_files": [], "new_routes": []}))
said = fake / "auto-said"
print(said.read_text().strip() if said.exists() else "AUTO stack")
sys.exit(int((fake / "auto-rc").read_text()) if (fake / "auto-rc").exists() else 0)
"""

WRAPPER = '#!/usr/bin/env bash\nexec python3 -I "$(dirname "$0")/standin.py" {name} "$@"\n'


class Rig:
    def __init__(self, tmp, page=False, real=False, real_change=None):
        self.tmp = tmp
        self.fake = tmp / "fake"
        self.bin = tmp / "bin"
        for d in (self.fake, self.bin, tmp / "config", tmp / "runner", tmp / "home"):
            d.mkdir(parents=True)
        (self.bin / "gh").write_text(FAKE_GH.format(python=sys.executable))
        (self.bin / "gh").chmod(0o755)
        self.origin = tmp / "origin.git"
        self.seed = tmp / "seed"
        if real:
            subprocess.run(["git", "clone", "-q", "--bare", "--no-local", str(ROOT), str(self.origin)], check=True, env={**os.environ, **IDENT})
            subprocess.run(["git", "clone", "-q", str(self.origin), str(self.seed)], check=True, env={**os.environ, **IDENT})
            self.g(self.seed, "checkout", "-q", "-B", "main")
            aws = self.seed / "deploy" / "aws"
            (aws / "standin.py").write_text(STANDIN)
            (aws / "pilot-rollout.sh").write_text(WRAPPER.format(name="pilot-rollout.sh"))
            self.release = self.commit("the rollout script stands in for the pilot")
            if real_change is None:
                self.put("docs/auto-deploy-integration.md", "A docs-only change for the integration case.\n")
            else:
                real_change(self.seed)
        else:
            subprocess.run(["git", "init", "-q", "--bare", "-b", "main", str(self.origin)], check=True)
            subprocess.run(["git", "init", "-q", "-b", "main", str(self.seed)], check=True)
            self.g(self.seed, "remote", "add", "origin", str(self.origin))
            self.put("README.md", "first\n")
            self.release = self.commit("the release the pilot runs")
            aws = self.seed / "deploy" / "aws"
            (aws / "rollout").mkdir(parents=True)
            (self.seed / "check").mkdir()
            shutil.copy(SCRIPT, aws / "auto-deploy.sh")
            shutil.copy(EVIDENCE_SH, self.seed / "check" / "ci_release_evidence.sh")
            (aws / "pilot-release").write_text(self.release + "\n")
            (aws / "standin.py").write_text(STANDIN)
            (aws / "pilot-rollout.sh").write_text(WRAPPER.format(name="pilot-rollout.sh"))
            if page:
                (aws / "page-release.sh").write_text(WRAPPER.format(name="page-release.sh"))
            (aws / "rollout" / "auto_input.py").write_text(FAKE_AUTO_INPUT)
            (self.seed / "check" / "ci_release_evidence.py").write_text(FAKE_EVIDENCE)
            self.commit("the deploy scripts and their stand-ins")
            self.put("crates/change.rs", "one\n")
        self.to = self.commit("a change to deploy")
        self.checkout = tmp / "checkout"
        subprocess.run(["git", "clone", "-q", "--branch", "main", str(self.origin), str(self.checkout)], check=True, env={**os.environ, **IDENT})
        self.save({"issues": [], "deployments": [], "runs": [], "jobs": {}, "dispatches": [], "calls": [], "main": self.to,
                   "labels": ["deploy-halt", "infra-drift"], "login": "github-actions[bot]"})

    def g(self, where, *args):
        return subprocess.run(["git", "-C", str(where), *args], capture_output=True, text=True, check=True, env={**os.environ, **IDENT}).stdout.strip()

    def put(self, rel, text):
        p = self.seed / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)

    def commit(self, message):
        self.g(self.seed, "add", "-A")
        self.g(self.seed, "commit", "-q", "-m", message)
        self.g(self.seed, "push", "-q", "origin", "HEAD:refs/heads/main")
        return self.g(self.seed, "rev-parse", "HEAD")

    def advance(self, rel="crates/next.rs"):
        self.put(rel, rel + "\n")
        self.to = self.commit("main moves on")
        st = self.state()
        st["main"] = self.to
        self.save(st)
        return self.to

    def side(self):
        self.g(self.seed, "checkout", "-q", "-b", "side", self.release)
        self.put("side.txt", "side\n")
        self.g(self.seed, "add", "-A")
        self.g(self.seed, "commit", "-q", "-m", "a commit main never held")
        self.g(self.seed, "push", "-q", "origin", "side")
        sha = self.g(self.seed, "rev-parse", "HEAD")
        self.g(self.seed, "checkout", "-q", "main")
        return sha

    def state(self):
        return json.loads((self.fake / "gh.json").read_text())

    def save(self, st):
        (self.fake / "gh.json").write_text(json.dumps(st))

    def accept_deployment(self, plan, stops, head, many=1):
        st = self.state()
        for _ in range(many):
            st["deployments"].append({"id": 500 + len(st["deployments"]), "sha": head, "ref": head, "environment": "plan-acceptance",
                                      "task": "plan-acceptance", "description": f"accepted-stops: {stops} head: {head}",
                                      "payload": {"plan": plan, "stops": stops, "head": head}, "statuses": []})
        self.save(st)

    def deployed(self, sha, kind="stack", states=("in_progress", "success"), rollout="auto-earlier", many=1):
        st = self.state()
        for _ in range(many):
            d = {"id": 500 + len(st["deployments"]), "sha": sha, "ref": sha, "environment": "pilot", "task": "deploy", "description": f"rollout {rollout}",
                 "payload": {"rollout": rollout}, "statuses": []}
            for s in states:
                d["statuses"].append({"state": s, "description": (f"{kind} {rollout}" if s == "success" else f"running {rollout}"), "environment": "pilot"})
            st["deployments"].append(d)
        self.save(st)

    def issue(self, title, state="open", body="", labels=("deploy-halt",)):
        st = self.state()
        st["issues"].append({"number": len(st["issues"]) + 1, "title": title, "body": body, "labels": list(labels), "state": state, "comments": []})
        self.save(st)

    def comment(self, number, body, login=None, kind=None):
        st = self.state()
        issue = next(i for i in st["issues"] if i["number"] == number)
        who = login or st.get("login", "github-actions[bot]")
        if kind is None:
            kind = "Bot" if who == st.get("login", "github-actions[bot]") else "User"
        issue["comments"].append({"user": {"login": who, "type": kind}, "body": body,
                                  "created_at": stamp(len(issue["comments"]))})
        self.save(st)

    def run(self, workflow, sha, status="completed", conclusion="success", event="push", jobs=None):
        st = self.state()
        rid = 8000 + len(st["runs"])
        st["runs"].append({"id": rid, "workflow": workflow, "head_sha": sha, "status": status, "conclusion": conclusion, "event": event,
                           "updated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())})
        stack = next((d["sha"] for d in reversed(st["deployments"]) if any(x["state"] == "success" and x["description"].startswith("stack ") for x in d["statuses"])), None)
        if jobs is not None:
            st["jobs"][str(rid)] = [{"id": rid * 100 + i, "name": n, "conclusion": "success"} for i, n in enumerate(jobs)]
            if workflow == "upgrade-snapshots.yml" and stack:
                st.setdefault("notes", {}).update({str(rid * 100 + i): [{"path": ".github", "annotation_level": "notice", "title": "upgrade-from", "message": stack}]
                                                   for i in range(len(jobs))})
        self.save(st)

    def touch(self, name, text=""):
        (self.fake / name).write_text(text)

    def env(self, extra=None, path=None):
        env = {k: v for k, v in os.environ.items() if k not in ("AWS_PROFILE", "GH_TOKEN", "GITHUB_TOKEN", "FBX_DEPLOY_ACCEPT", "FBX_DEPLOY_ACTOR", "FBX_PILOT_RELEASE")}
        env.update(IDENT)
        env.update({"PATH": path or f"{self.bin}:{os.environ['PATH']}", "FAKE": str(self.fake), "FAKE_ORIGIN": str(self.origin), "FBX_PILOT_CONFIG": str(self.tmp / "config"),
                    "FBX_DEPLOY_LOGS": str(self.tmp / "logs"), "RUNNER_TEMP": str(self.tmp / "runner"),
                    "HOME": str(self.tmp / "home"), "GITHUB_SERVER_URL": "https://github.com", "GITHUB_REPOSITORY": "owner/repo",
                    "GITHUB_RUN_ID": "4242", "SSH_AUTH_SOCK": str(self.tmp / "agent.sock")})
        env.update(extra or {})
        return env

    def go(self, extra=None, path=None, args=()):
        r = subprocess.run(["bash", str(self.checkout / "deploy" / "aws" / "auto-deploy.sh"), *args], env=self.env(extra, path),
                           capture_output=True, text=True, timeout=300, check=False, cwd=self.checkout)
        return r.returncode, r.stdout + r.stderr

    def calls(self, tool=None):
        p = self.fake / "calls.jsonl"
        rows = [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []
        return [c for c in rows if (tool is None and c["tool"] in ("pilot-rollout.sh", "page-release.sh")) or c["tool"] == tool]

    def order(self):
        p = self.fake / "order"
        return p.read_text().split("\n")[:-1] if p.exists() else []

    def lines(self, name):
        p = self.fake / name
        return [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []

    def open_issues(self):
        return [i for i in self.state()["issues"] if i["state"] == "open"]

    def posted(self):
        return [c for c in self.state()["calls"] if c[:1] == ["api"] and "POST" in c]


def deployment_states(rig):
    return [(d["sha"], [s["state"] for s in d["statuses"]], [s.get("description") for s in d["statuses"]]) for d in rig.state()["deployments"]]


PLAN_BODY = "stops: tasks:sshd,migration:V30\ncommit: x\nreason: plan\n"


def halt_in_force(tmp):
    problems = []
    r = Rig(tmp / "halt")
    r.issue("deploy-halt (failed): stack rollout exited 1 at W8 [rollout auto-x]")
    r.deployed(r.release, rollout="auto-x")
    rc, out = r.go()
    if rc != 0 or "deploy-halt issue #1" not in out or r.calls() or r.posted() or r.lines("evidence-calls.jsonl") or r.lines("auto-input-calls.jsonl"):
        problems.append(f"an open deploy-halt issue should stop the run quietly before any evidence, input or deploy: {rc} {out[-300:]}")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": "tasks:sshd,migration:V30"})
    if rc != 1 or "accept passes only a plan halt" not in out or r.calls() or r.posted():
        problems.append(f"accept with a failed-rollout halt also open should refuse with exit 1: {rc} {out[-300:]}")
    p = Rig(tmp / "halt-plan")
    p.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    rc, out = p.go()
    if rc != 0 or "accept" not in out or p.calls() or p.posted():
        problems.append(f"a plan halt with no accept should stop the run quietly: {rc} {out[-300:]}")
    rc, out = p.go({"FBX_DEPLOY_ACCEPT": "tasks:sshd"})
    if rc != 1 or "is not exactly the stops" not in out or p.calls():
        problems.append(f"accept that is not exactly the plan halt's stops should refuse: {rc} {out[-300:]}")
    rc, out = p.go({"FBX_DEPLOY_ACCEPT": "tasks:sshd,migration:V30"})
    inputs = p.lines("auto-input-calls.jsonl")
    if rc != 0 or len(p.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", "tasks:sshd,migration:V30"]:
        problems.append(f"accept equal to the plan halt's stops should pass it to auto_input.py and deploy: {rc} {inputs} {out[-300:]}")
    if p.open_issues() or not p.state()["issues"][0]["comments"]:
        problems.append(f"a successful accepted deploy should close the plan halt with a comment: {p.state()['issues']}")
    closed = Rig(tmp / "halt-closed")
    closed.issue("deploy-halt (failed): an old one [rollout auto-old]", state="closed")
    rc, out = closed.go()
    if rc != 0 or len(closed.calls("pilot-rollout.sh")) != 1:
        problems.append(f"a closed deploy-halt issue should not stop a deploy: {rc} {out[-300:]}")
    return problems


PLAN_STOPS = "tasks:sshd,migration:V30"
ACCEPTED = ("deploy-halt", "deploy-accepted")


def edits(rig):
    return [c for c in rig.state()["calls"] if c[:2] == ["issue", "edit"]]


def an_accepted_plan_deploys_after_its_wait(tmp):
    problems = []
    r = Rig(tmp / "accept-sticks")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    r.touch("needs", "yes crates/fbx-journal/src/kinds.rs changed")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    if rc != 0 or "WAIT upgrade-snapshots started" not in out.splitlines() or r.calls():
        return [f"an accepted plan whose snapshot evidence is missing should start the snapshot run and print WAIT: {rc} {out[-300:]}"]
    issue = r.state()["issues"][0]
    if issue["state"] != "open" or issue["labels"] != list(ACCEPTED) or edits(r) != [["issue", "edit", "1", "--add-label", "deploy-accepted"]]:
        problems.append(f"the accepting run should label the plan halt deploy-accepted once, with gh issue edit, and leave it open: {issue} {edits(r)}")
    st = r.state()
    st["runs"][0].update({"status": "completed", "conclusion": "success"})
    r.save(st)
    r.touch("needs", "no the run on main's head covers it")
    rc, out = r.go()
    inputs = r.lines("auto-input-calls.jsonl")
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or inputs[-1][3:] != ["--accept", PLAN_STOPS]:
        problems.append(f"the next run with no accept input should deploy as accepted, passing the halt's own stops to auto_input.py: {rc} {inputs[-1:]} {out[-300:]}")
    if r.open_issues() or not r.state()["issues"][0]["comments"]:
        problems.append(f"the deploy should close the accepted plan halt with a comment: {r.state()['issues']}")
    if len(edits(r)) != 1:
        problems.append(f"a run on an already labelled halt should not label it again: {edits(r)}")
    b = Rig(tmp / "accept-sticks-busy")
    b.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    b.touch("idle-rc", "3")
    b.touch("idle-out", "WAIT 3 containers are running")
    rc, out = b.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    if rc != 0 or "WAIT idle containers" not in out.splitlines() or b.calls() or b.state()["issues"][0]["labels"] != list(ACCEPTED):
        problems.append(f"an accepted plan on a busy box should print WAIT and keep the acceptance as the label: {rc} {b.state()['issues']} {out[-300:]}")
    (b.fake / "idle-rc").unlink()
    (b.fake / "idle-out").unlink()
    rc, out = b.go()
    if rc != 0 or len(b.calls("pilot-rollout.sh")) != 1 or b.open_issues():
        problems.append(f"once the box is idle a run with no accept input should deploy the accepted plan and close its halt: {rc} {out[-300:]}")
    return problems


def an_unlabelled_plan_halt_still_waits(tmp):
    problems = []
    r = Rig(tmp / "accept-unlabelled")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    r.touch("needs", "yes Cargo.lock changed")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    if rc != 0 or r.state()["issues"][0]["labels"] != list(ACCEPTED):
        return [f"the accepting run should label its plan halt: {rc} {r.state()['issues']} {out[-300:]}"]
    r.issue("deploy-halt (plan): def needs a person to accept its stops", body=PLAN_BODY)
    before = len(r.lines("auto-input-calls.jsonl")), len(r.lines("evidence-calls.jsonl")), len(r.posted()), len(r.state()["dispatches"])
    rc, out = r.go()
    after = len(r.lines("auto-input-calls.jsonl")), len(r.lines("evidence-calls.jsonl")), len(r.posted()), len(r.state()["dispatches"])
    if rc != 0 or r.calls() or before != after or len(edits(r)) != 1 or len(r.open_issues()) != 1:
        problems.append(f"a run with no accept input and an open plan halt without the label should exit quietly before any input, evidence, record or host call: {rc} {before} {after} {out[-300:]}")
    issues = r.state()["issues"]
    if len(issues) != 2 or issues[0]["state"] != "closed" or not any(c["body"] == "superseded by 2" for c in issues[0]["comments"]) or r.open_issues()[0]["number"] != 2:
        problems.append(f"the older plan halt should be closed as superseded by the newest, which waits: {issues}")
    if "deploy-halt issue #2 waits for a person to accept its stops" not in out:
        problems.append(f"the quiet exit should name only the plan halt that lacks deploy-accepted: {out[-300:]}")
    return problems


def an_acceptance_never_passes_another_halt(tmp):
    problems = []
    r = Rig(tmp / "accept-other")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    r.touch("idle-rc", "3")
    r.touch("idle-out", "WAIT the timeshift process is running")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    if rc != 0 or "WAIT idle timeshift" not in out.splitlines() or r.state()["issues"][0]["labels"] != list(ACCEPTED):
        return [f"the accepting run should label its plan halt before it waits: {rc} {r.state()['issues']} {out[-300:]}"]
    (r.fake / "idle-rc").unlink()
    (r.fake / "idle-out").unlink()
    r.issue("deploy-halt (failed): stack rollout exited 1 at W8 [rollout auto-x]")
    rc, out = r.go()
    if rc != 0 or r.calls() or "deploy-halt issue #2 stops every automatic deploy" not in out or len(r.open_issues()) != 2:
        problems.append(f"a labelled plan halt beside another halt should stop quietly and touch nothing: {rc} {out[-300:]}")
    st = r.state()
    st["issues"][1]["state"] = "closed"
    r.save(st)
    rc, out = r.go()
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or r.open_issues():
        problems.append(f"once the other halt is closed, the acceptance should still hold and deploy: {rc} {out[-300:]}")
    return problems


def an_acceptance_main_outgrew_is_retired(tmp):
    problems = []
    r = Rig(tmp / "accept-moved")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.to}")
    r.accept_deployment(1, PLAN_STOPS, r.to)
    r.advance()
    r.touch("auto-said", PLAN_SAID)
    r.touch("auto-rc", "3")
    rc, out = r.go()
    inputs = r.lines("auto-input-calls.jsonl")
    issues = r.state()["issues"]
    if rc != 0 or r.calls() or r.posted() or len(inputs) != 1 or inputs[0][1] != r.to or inputs[0][3:] != ["--accept", PLAN_STOPS]:
        problems.append(f"a labelled plan halt whose stops do not clear main's new head should be tried as accepted, then end 0 with no deploy: {rc} {inputs} {out[-300:]}")
    if len(issues) != 1 or issues[0]["state"] != "closed" or not any(r.to in c["body"] for c in issues[0]["comments"]) or not any("superseded" in c["body"] for c in issues[0]["comments"]) or "do not clear" not in out:
        problems.append(f"the outgrown plan halt should be closed as superseded with a comment naming main's head, and nothing else opened: {issues} {out[-300:]}")
    rc, out = r.go()
    issues = r.state()["issues"]
    if rc != 1 or r.calls() or len(issues) != 2 or r.lines("auto-input-calls.jsonl")[-1][3:] != [] or f"PLAN {PLAN_NAMES}" not in out.splitlines():
        problems.append(f"the next run should class main's head afresh, with no accept, and stop on its own stops: {rc} {out[-300:]}")
    elif issues[1]["state"] != "open" or issues[1]["labels"] != ["deploy-halt"] or f"stops: {PLAN_NAMES}\n" not in issues[1]["body"]:
        problems.append(f"a new unlabelled plan halt should list the stops main's head needs: {issues[1]}")
    rc, out = r.go()
    if rc != 0 or r.calls() or "waits for a person to accept its stops" not in out:
        problems.append(f"a run after that with no accept input should wait for a person on the new halt: {rc} {out[-300:]}")
    n = Rig(tmp / "accept-moved-clear")
    n.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    n.comment(1, f"accepted-stops: {PLAN_STOPS} head: {n.to}")
    n.accept_deployment(1, PLAN_STOPS, n.to)
    n.advance()
    n.touch("auto-said", PLAN_SAID)
    n.touch("auto-rc", "3")
    rc, out = n.go()
    (n.fake / "auto-said").unlink()
    (n.fake / "auto-rc").unlink()
    rc2, out2 = n.go()
    if rc != 0 or rc2 != 0 or len(n.calls("pilot-rollout.sh")) != 1 or n.open_issues() or len(n.state()["issues"]) != 1 or n.lines("auto-input-calls.jsonl")[-1][3:] != []:
        problems.append(f"when main's new head needs no person, the run after the outgrown halt closes should deploy it with no accept: {rc} {rc2} {out2[-300:]}")
    d = Rig(tmp / "accept-moved-dispatch")
    d.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    d.touch("auto-said", PLAN_SAID)
    d.touch("auto-rc", "3")
    rc, out = d.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    if rc != 1 or d.calls() or "the accepted stops do not clear" not in out or len(d.state()["issues"]) != 1 \
            or d.state()["issues"][0]["state"] != "closed" or not any("superseded" in c["body"] for c in d.state()["issues"][0]["comments"]):
        problems.append(f"a person's accept that does not clear main's head should still stop as before, closing the old halt as superseded and opening nothing: {rc} {d.state()['issues']} {out[-300:]}")
    return problems


def acceptance_follows_the_pipeline_comment(tmp):
    problems = []
    r = Rig(tmp / "accept-comment-body-edit")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    r.touch("idle-rc", "3")
    r.touch("idle-out", "WAIT 2 containers are running")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    if rc != 0 or "WAIT idle containers" not in out.splitlines() or r.state()["issues"][0]["labels"] != list(ACCEPTED):
        return [f"the accepting run should write the comment, label the halt and wait: {rc} {r.state()['issues']} {out[-300:]}"]
    comments = r.state()["issues"][0]["comments"]
    if not any(c["user"]["login"] == r.state()["login"] and c["user"]["type"] == "Bot" and c["body"] == f"accepted-stops: {PLAN_STOPS} head: {r.to}" for c in comments):
        problems.append(f"the accepting run should record the accepted stops and main's head in one comment: {comments}")
    st = r.state()
    st["issues"][0]["body"] = "stops: something:else\ncommit: x\n"
    r.save(st)
    (r.fake / "idle-rc").unlink()
    (r.fake / "idle-out").unlink()
    rc, out = r.go()
    inputs = r.lines("auto-input-calls.jsonl")
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", PLAN_STOPS]:
        problems.append(f"a run after the body is edited should still deploy with the comment's stops: {rc} {inputs[-1:]} {out[-300:]}")
    if r.open_issues():
        problems.append(f"the successful deploy of the accepted plan should close its halt: {r.state()['issues']}")
    return problems


def a_hand_label_without_a_comment_does_not_accept(tmp):
    problems = []
    r = Rig(tmp / "accept-hand-label")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.accept_deployment(1, PLAN_STOPS, r.to)
    rc, out = r.go()
    if rc != 0 or r.calls() or r.lines("auto-input-calls.jsonl") or r.posted() or "waits for a person" not in out:
        problems.append(f"a deploy-accepted label and an acceptance deployment record with no pipeline comment should wait quietly, never deploy: {rc} {out[-300:]}")
    g = Rig(tmp / "accept-bad-stops-comment")
    g.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    g.comment(1, f"accepted-stops: tasks:sshd;reboot head: {g.release}")
    g.accept_deployment(1, "tasks:sshd;reboot", g.release)
    rc, out = g.go()
    if rc != 0 or g.calls() or g.lines("auto-input-calls.jsonl") or g.posted() or "waits for a person" not in out:
        problems.append(f"a pipeline comment whose stops fail the stops rule should not accept: {rc} {out[-300:]}")
    return problems


def a_tabbed_body_that_says_accepted_does_not_accept(tmp):
    problems = []
    r = Rig(tmp / "accept-tab-body")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body="stops: tasks:sshd\taccepted\ncommit: x\nreason: plan\n")
    rc, out = r.go()
    if rc != 0 or r.calls() or r.lines("auto-input-calls.jsonl") or r.posted() or "waits for a person" not in out:
        problems.append(f"an issue body with a tab and the word accepted should not pass as accepted: {rc} {r.calls()} {r.lines('auto-input-calls.jsonl')} {out[-300:]}")
    return problems


def a_comment_from_another_login_is_ignored(tmp):
    problems = []
    r = Rig(tmp / "accept-other-login")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.release}", login="someone-else")
    r.accept_deployment(1, PLAN_STOPS, r.release)
    rc, out = r.go()
    if rc != 0 or r.calls() or r.lines("auto-input-calls.jsonl") or r.posted() or "waits for a person" not in out:
        problems.append(f"an accepted-stops comment by another login should not accept: {rc} {out[-300:]}")
    n = Rig(tmp / "accept-pipeline-over-other")
    n.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    n.comment(1, f"accepted-stops: {PLAN_STOPS} head: {n.release}")
    n.comment(1, f"accepted-stops: other:stops head: {n.release}", login="someone-else")
    n.accept_deployment(1, PLAN_STOPS, n.release)
    n.accept_deployment(1, "other:stops", n.release)
    rc, out = n.go()
    inputs = n.lines("auto-input-calls.jsonl")
    if rc != 0 or len(n.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", PLAN_STOPS]:
        problems.append(f"a newer accepted-stops comment by another login should be ignored in favour of the pipeline's: {rc} {inputs[-1:]} {out[-300:]}")
    return problems


def the_pipeline_bot_rest_comment_is_accepted(tmp):
    problems = []
    r = Rig(tmp / "accept-rest-bot")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    r.touch("idle-rc", "3")
    r.touch("idle-out", "WAIT 2 containers are running")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    comments = r.state()["issues"][0]["comments"]
    if rc != 0 or "WAIT idle containers" not in out.splitlines() or r.state()["issues"][0]["labels"] != list(ACCEPTED) \
            or not any(c["user"] == {"login": "github-actions[bot]", "type": "Bot"} and c["body"] == f"accepted-stops: {PLAN_STOPS} head: {r.to}" for c in comments):
        return [f"the accepting run should write accepted stops and main's head as a Bot comment whose login is github-actions[bot], then label the halt and wait: {rc} {comments} {out[-300:]}"]
    (r.fake / "idle-rc").unlink()
    (r.fake / "idle-out").unlink()
    rc, out = r.go()
    inputs = r.lines("auto-input-calls.jsonl")
    calls = r.state()["calls"]
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", PLAN_STOPS] or r.open_issues():
        problems.append(f"a REST-shaped comment by github-actions[bot] of type Bot with its acceptance deployment record should accept the plan and deploy: {rc} {inputs[-1:]} {out[-300:]}")
    if any(c[:2] == ["api", "graphql"] for c in calls) or any(c[:2] == ["api", "user"] for c in calls):
        problems.append(f"the run should read no viewer or user login, only the REST comments: {calls[:3]}")
    if not any(c[:1] == ["api"] and "environment=plan-acceptance" in c[1] and "comments" not in c[1] for c in calls):
        problems.append(f"the run should read the plan-acceptance deployments: {calls[:6]}")
    return problems


def only_a_bot_with_the_pipeline_login_accepts(tmp):
    problems = []
    for name, login, kind in (("person", "rahul", "User"), ("no-suffix", "github-actions", "Bot"), ("other-bot", "other-bot[bot]", "Bot")):
        r = Rig(tmp / f"accept-ignored-{name}")
        r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
        r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.to}", login=login, kind=kind)
        r.accept_deployment(1, PLAN_STOPS, r.to)
        rc, out = r.go()
        if rc != 0 or r.calls() or r.lines("auto-input-calls.jsonl") or r.posted() or "waits for a person" not in out:
            problems.append(f"an accepted-stops comment by {login} ({kind}) should not accept, even with a matching acceptance deployment record: {rc} {out[-300:]}")
    return problems


def another_actor_accepts_only_its_bot_comment(tmp):
    problems = []
    r = Rig(tmp / "accept-other-actor")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, "accepted-stops: tasks:sshd head: " + r.to, login="other-bot[bot]", kind="Bot")
    r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.to}")
    r.accept_deployment(1, "tasks:sshd", r.to)
    r.accept_deployment(1, PLAN_STOPS, r.to)
    rc, out = r.go({"FBX_DEPLOY_ACTOR": "other-bot[bot]"})
    inputs = r.lines("auto-input-calls.jsonl")
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", "tasks:sshd"]:
        problems.append(f"FBX_DEPLOY_ACTOR should accept only that bot's comment, not the newer pipeline one: {rc} {inputs[-1:]} {out[-300:]}")
    g = Rig(tmp / "accept-other-actor-ignores-pipeline")
    g.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    g.comment(1, f"accepted-stops: {PLAN_STOPS} head: {g.to}")
    g.accept_deployment(1, PLAN_STOPS, g.to)
    rc, out = g.go({"FBX_DEPLOY_ACTOR": "other-bot[bot]"})
    if rc != 0 or g.calls() or g.lines("auto-input-calls.jsonl") or g.posted() or "waits for a person" not in out:
        problems.append(f"with FBX_DEPLOY_ACTOR set, the default github-actions[bot] comment should not accept: {rc} {out[-300:]}")
    return problems


def comments_beyond_one_page_are_read(tmp):
    problems = []
    r = Rig(tmp / "accept-pages")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, "accepted-stops: tasks:sshd head: " + r.to)
    for i in range(35):
        r.comment(1, f"note {i}", login="rahul", kind="User")
    r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.to}")
    r.accept_deployment(1, "tasks:sshd", r.to)
    r.accept_deployment(1, PLAN_STOPS, r.to)
    rc, out = r.go()
    inputs = r.lines("auto-input-calls.jsonl")
    asked = [c for c in r.state()["calls"] if c[:1] == ["api"] and c[1].split("/")[-1] == "comments"]
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", PLAN_STOPS]:
        problems.append(f"the newest matching comment on a later page should win: {rc} {inputs[-1:]} {out[-300:]}")
    if not asked or "--paginate" not in asked[0]:
        problems.append(f"open plan comments should be read with gh api --paginate: {asked}")
    return problems


def a_comment_without_the_acceptance_record_does_not_accept(tmp):
    problems = []
    r = Rig(tmp / "accept-forged-comment")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.to}")
    rc, out = r.go()
    if rc != 0 or r.calls() or r.lines("auto-input-calls.jsonl") or r.posted() or "waits for a person" not in out:
        problems.append(f"a github-actions[bot] Bot comment and the deploy-accepted label without an acceptance deployment record should wait quietly, never deploy: {rc} {out[-300:]}")
    for name, plan, stops, head in (("other-plan", 2, PLAN_STOPS, r.to), ("other-stops", 1, "tasks:sshd", r.to), ("other-head", 1, PLAN_STOPS, r.release)):
        n = Rig(tmp / f"accept-record-wrong-{name}")
        n.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
        n.comment(1, f"accepted-stops: {PLAN_STOPS} head: {n.to}")
        n.accept_deployment(plan, stops, head)
        rc, out = n.go()
        if rc != 0 or n.calls() or n.lines("auto-input-calls.jsonl") or n.posted() or "waits for a person" not in out:
            problems.append(f"an acceptance deployment record for {name} should not accept the comment: {rc} {out[-300:]}")
    return problems


def the_accepting_run_records_the_acceptance_deployment(tmp):
    problems = []
    r = Rig(tmp / "accept-record-written")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    r.touch("idle-rc", "3")
    r.touch("idle-out", "WAIT 2 containers are running")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    recs = [d for d in r.state()["deployments"] if d["environment"] == "plan-acceptance"]
    if rc != 0 or "WAIT idle containers" not in out.splitlines() or len(recs) != 1 or recs[0]["payload"] != {"plan": 1, "stops": PLAN_STOPS, "head": r.to} \
            or recs[0]["ref"] != r.to or recs[0]["sha"] != r.to or recs[0]["task"] != "plan-acceptance":
        return [f"the accepting run should record the accepted stops as one plan-acceptance deployment of main's head with payload plan, stops and head: {rc} {recs} {out[-300:]}"]
    calls = r.state()["calls"]
    comment_i = next((i for i, c in enumerate(calls) if c[:2] == ["issue", "comment"]), -1)
    deploy_i = next((i for i, c in enumerate(calls) if c[:1] == ["api"] and "POST" in c and any("deployments" in str(a) for a in c)), -1)
    create_i = next((i for i, c in enumerate(calls) if c[:2] == ["label", "create"]), -1)
    edit_i = next((i for i, c in enumerate(calls) if c[:2] == ["issue", "edit"] and "deploy-accepted" in c), -1)
    if min(comment_i, deploy_i, create_i, edit_i) < 0 or not comment_i < deploy_i < create_i < edit_i:
        problems.append(f"the accepting run should write the comment, then the acceptance deployment, then create and add the label: {calls}")
    return problems


def an_acceptance_record_on_a_later_page_is_read(tmp):
    problems = []
    r = Rig(tmp / "accept-record-pages")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.to}")
    r.accept_deployment(1, PLAN_STOPS, r.to)
    for _ in range(100):
        r.accept_deployment(2, "tasks:sshd", r.release)
    rc, out = r.go()
    inputs = r.lines("auto-input-calls.jsonl")
    pages = sorted({re.search(r"&page=([0-9]+)$", c[1]).group(1) for c in r.state()["calls"] if c[:1] == ["api"] and "environment=plan-acceptance" in c[1]})
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", PLAN_STOPS] or pages != ["1", "2", "3"]:
        problems.append(f"the acceptance deployment record on the second page should be found: {rc} {pages} {inputs[-1:]} {out[-300:]}")
    return problems


def an_unreadable_acceptance_record_list_stops_the_run(tmp):
    problems = []
    r = Rig(tmp / "accept-records-fail")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.to}")
    r.accept_deployment(1, PLAN_STOPS, r.to)
    r.touch("gh-fail-accept-list")
    rc, out = r.go()
    if rc != 1 or r.calls() or r.lines("auto-input-calls.jsonl") or r.posted() or "plan-acceptance deployments" not in out or "waits for a person" in out:
        problems.append(f"a failed acceptance deployments read should stop the run with its reason, never treat it as no acceptance record: {rc} {out[-300:]}")
    return problems


def a_crash_after_the_comment_before_the_record_leaves_no_acceptance(tmp):
    problems = []
    r = Rig(tmp / "accept-crash-before-record")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    r.touch("gh-fail-accept-deploy")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    issue = r.state()["issues"][0]
    if rc != 1 or not any(c["body"] == f"accepted-stops: {PLAN_STOPS} head: {r.to}" for c in issue["comments"]) or "could not record the accepted stops" not in out \
            or issue["labels"] != ["deploy-halt"]:
        return [f"the accepting run should write the comment and stop when the acceptance record fails, before any label: {rc} {issue} {out[-300:]}"]
    (r.fake / "gh-fail-accept-deploy").unlink()
    st = r.state()
    st["issues"][0]["labels"] = list(ACCEPTED)
    r.save(st)
    posted_before = len(r.posted())
    rc, out = r.go()
    if rc != 0 or r.calls() or r.lines("auto-input-calls.jsonl") or len(r.posted()) != posted_before or "waits for a person" not in out:
        problems.append(f"a hand-added label after a crash before the acceptance record must not accept the plan: {rc} {out[-300:]}")
    return problems


def an_unreadable_comment_list_stops_the_run(tmp):
    problems = []
    r = Rig(tmp / "accept-comments-fail")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, f"accepted-stops: {PLAN_STOPS} head: {r.to}")
    r.touch("gh-fail-comments")
    rc, out = r.go()
    if rc != 1 or r.calls() or r.lines("auto-input-calls.jsonl") or r.posted() or "could not read the comments" not in out or "waits for a person" in out:
        problems.append(f"a failed comments read should stop the run with its reason, never treat it as no comments: {rc} {out[-300:]}")
    return problems


def a_crash_after_the_comment_leaves_a_hand_label_unaccepted(tmp):
    problems = []
    r = Rig(tmp / "accept-crash-hand-label")
    st = r.state()
    st["labels"].append("deploy-accepted")
    r.save(st)
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.touch("gh-fail-label-create")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    issue = r.state()["issues"][0]
    if rc != 1 or not any(c["body"] == f"accepted-stops: {PLAN_STOPS} head: {r.to}" for c in issue["comments"]) or "could not create the deploy-accepted label" not in out:
        return [f"the accepting run should write the accepted-stops comment and stop when the next label step fails: {rc} {issue['comments']} {out[-300:]}"]
    (r.fake / "gh-fail-label-create").unlink()
    posted_before = len(r.posted())
    rc, out = r.go()
    if rc != 0 or r.calls() or r.lines("auto-input-calls.jsonl") or len(r.posted()) != posted_before or "waits for a person" not in out:
        problems.append(f"after a crash between the comment and the label, the hand-added label must not accept the plan: {rc} {r.state()['issues']} {out[-300:]}")
    return problems


def the_newest_plan_halt_supersedes_the_older(tmp):
    problems = []
    r = Rig(tmp / "accept-two-plans")
    r.issue("deploy-halt (plan): older needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(1, f"accepted-stops: tasks:sshd head: {r.release}")
    r.accept_deployment(1, "tasks:sshd", r.release)
    r.issue("deploy-halt (plan): newest needs a person to accept its stops", body=PLAN_BODY, labels=ACCEPTED)
    r.comment(2, f"accepted-stops: {PLAN_STOPS} head: {r.release}")
    r.accept_deployment(2, PLAN_STOPS, r.release)
    rc, out = r.go()
    issues = r.state()["issues"]
    inputs = r.lines("auto-input-calls.jsonl")
    if len(issues) != 2 or issues[0]["state"] != "closed" or not any(c["body"] == "superseded by 2" for c in issues[0]["comments"]):
        problems.append(f"the older open plan halt should be closed with a comment superseded by 2: {issues}")
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", PLAN_STOPS] or r.open_issues():
        problems.append(f"the newest plan halt should proceed with its own stops and close on success: {rc} {inputs[-1:]} {r.state()['issues']} {out[-300:]}")
    return problems


def the_accepted_label_is_created_before_it_is_added(tmp):
    problems = []
    r = Rig(tmp / "accept-label-create")
    if "deploy-accepted" in r.state()["labels"]:
        return ["the stand-in should start without the deploy-accepted label"]
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    r.touch("idle-rc", "3")
    r.touch("idle-out", "WAIT 2 containers are running")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": PLAN_STOPS})
    calls = r.state()["calls"]
    creates = [i for i, c in enumerate(calls) if c[:2] == ["label", "create"]]
    comments = [i for i, c in enumerate(calls) if c[:2] == ["issue", "comment"]]
    edits_idx = [i for i, c in enumerate(calls) if c[:2] == ["issue", "edit"]]
    if rc != 0 or "WAIT idle containers" not in out.splitlines() or r.state()["issues"][0]["labels"] != list(ACCEPTED):
        return problems + [f"the accepting run should create the missing label, add it and wait: {rc} {r.state()['issues']} {out[-300:]}"]
    if not creates or not comments or not edits_idx or not comments[0] < creates[0] < edits_idx[0]:
        problems.append(f"the run should write the accepted-stops comment, then create the label, then add it: {calls}")
    else:
        create = calls[creates[0]]
        if create[:3] != ["label", "create", "deploy-accepted"] or "--force" not in create or "--color" not in create or "--description" not in create \
                or not create[create.index("--color") + 1] or not create[create.index("--description") + 1]:
            problems.append(f"the label should be created with --force, a colour and a description: {create}")
    if "deploy-accepted" not in r.state()["labels"]:
        problems.append(f"the stand-in should hold the created label: {r.state()['labels']}")
    return problems


def nothing_to_deploy(tmp):
    problems = []
    r = Rig(tmp / "nothing")
    r.deployed(r.to)
    rc, out = r.go()
    if rc != 0 or "nothing to deploy" not in out or r.calls() or r.posted() or r.lines("evidence-calls.jsonl"):
        problems.append(f"main's head already deployed should end quietly with nothing run: {rc} {out[-300:]}")
    p = Rig(tmp / "nothing-page")
    p.deployed(p.release)
    p.deployed(p.to, kind="page")
    rc, out = p.go()
    if rc != 0 or "nothing to deploy" not in out or p.calls():
        problems.append(f"main's head already deployed by the page path should end quietly: {rc} {out[-300:]}")
    return problems


def release_from_every_page(tmp):
    problems = []
    r = Rig(tmp / "pages")
    r.deployed(r.release)
    r.deployed(r.release, kind="page", rollout="auto-page", many=150)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    pages = sorted({re.search(r"&page=([0-9]+)$", c[1]).group(1) for c in r.state()["calls"] if c[:1] == ["api"] and "deployments?environment=pilot" in c[1]})
    if rc != 0 or len(calls) != 1 or calls[0]["release"] != r.release or pages != ["1", "2"]:
        problems.append(f"the stack release behind 150 page deployments should be found on the second page: {rc} {pages} {out[-300:]}")
    n = Rig(tmp / "no-stack")
    n.deployed(n.release, kind="page", rollout="auto-page")
    rc, out = n.go()
    titles = [i["title"] for i in n.open_issues()]
    if rc != 1 or n.calls() or len(titles) != 1 or not titles[0].startswith("deploy-halt (no release)"):
        problems.append(f"deployments with no successful stack deployment should halt, never fall back to the pointer file: {rc} {titles} {out[-300:]}")
    return problems


def not_an_ancestor(tmp):
    problems = []
    r = Rig(tmp / "ancestor")
    r.deployed(r.side())
    rc, out = r.go()
    if rc != 1 or "not an ancestor" not in out or r.calls() or r.lines("evidence-calls.jsonl") or [c for c in r.posted() if "repos/{owner}/{repo}/deployments" in c]:
        problems.append(f"a recorded release that main never held should refuse before evidence or deploy: {rc} {out[-300:]}")
    titles = [i["title"] for i in r.open_issues()]
    if len(titles) != 1 or not titles[0].startswith("deploy-halt (not on main)"):
        problems.append(f"a release main never held should open one deploy-halt issue: {titles}")
    return problems


def snapshots_needed(tmp):
    problems = []
    r = Rig(tmp / "snapshots")
    r.touch("needs", "yes crates/fbx-journal/src/kinds.rs changed")
    rc, out = r.go()
    st = r.state()
    if rc != 0 or "WAIT upgrade-snapshots started" not in out.splitlines() or st["dispatches"] != [{"workflow": "upgrade-snapshots.yml", "ref": "main"}] or r.calls():
        problems.append(f"needed snapshot evidence with no run on main's head should start upgrade-snapshots on main once and print WAIT: {rc} {st['dispatches']} {out[-300:]}")
    if [c for c in r.lines("evidence-calls.jsonl") if c[0] == "needs-snapshots"][:1] != [["needs-snapshots", r.release, r.to]]:
        problems.append(f"needs-snapshots should be asked from the release to main's head: {r.lines('evidence-calls.jsonl')}")
    if r.order()[:3] != ["runs", "auto_input", "evidence needs-snapshots"]:
        problems.append(f"the run should confirm the release, then class the change, then ask needs-snapshots: {r.order()}")
    rc, out = r.go()
    if rc != 0 or len(r.state()["dispatches"]) != 1 or "WAIT upgrade-snapshots running" not in out.splitlines() or r.calls():
        problems.append(f"a second run while the snapshot run is queued should print WAIT and start no other: {rc} {r.state()['dispatches']} {out[-300:]}")
    st = r.state()
    st["runs"][0].update({"status": "completed", "conclusion": "success"})
    r.save(st)
    rc, out = r.go()
    if rc != 1 or len(r.state()["dispatches"]) != 1 or r.calls() or r.open_issues():
        problems.append(f"a snapshot run this deploy started that succeeded but still does not cover main's head should end the run 1, never deploy and never start another: {rc} {out[-300:]}")
    r.touch("needs", "no the run on main's head covers it")
    rc, out = r.go()
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"once needs-snapshots says no the deploy should go on: {rc} {out[-300:]}")
    s = Rig(tmp / "snapshots-stale")
    s.touch("needs", "yes the run on main's head upgraded from another release")
    s.run("upgrade-snapshots.yml", s.to, event="schedule")
    rc, out = s.go()
    if rc != 0 or s.state()["dispatches"] != [{"workflow": "upgrade-snapshots.yml", "ref": "main"}] or s.calls():
        problems.append(f"a successful scheduled run on main's head that does not qualify should start one fresh run and never fall through to the gate: {rc} {s.state()['dispatches']} {out[-300:]}")
    if [c for c in s.lines("evidence-calls.jsonl") if len(c) == 1]:
        problems.append(f"needs-snapshots yes must never reach the evidence gate: {s.lines('evidence-calls.jsonl')}")
    for conclusion in ("failure", "cancelled", "timed_out"):
        f = Rig(tmp / f"snapshots-{conclusion}")
        f.touch("needs", "yes Cargo.lock changed")
        f.run("upgrade-snapshots.yml", f.to, event="schedule")
        f.run("upgrade-snapshots.yml", f.to, conclusion=conclusion, event="workflow_dispatch")
        rc, out = f.go()
        if rc != 1 or f.state()["dispatches"] or f.calls() or f.open_issues() or f"upgrade-snapshots ended {conclusion}" not in out:
            problems.append(f"a newest snapshot run on main's head that ended {conclusion} should end the run 1 with one line, no second dispatch and no halt: {rc} {f.state()['dispatches']} {out[-300:]}")
    return problems


def evidence_pending_or_failed(tmp):
    problems = []
    for name, setup, want_rc, want in (
            ("none", lambda r: None, 0, "WAIT no CI run on main has started"),
            ("running", lambda r: r.run("ci.yml", r.to, status="in_progress", conclusion=None), 0, "WAIT CI run 8000 on"),
            ("failed", lambda r: r.run("ci.yml", r.to, conclusion="failure"), 1, "ended failure"),
            ("green-but-no", lambda r: r.run("ci.yml", r.to), 1, "the evidence gate says no"),
            ("pull-request-only", lambda r: r.run("ci.yml", r.to, conclusion="failure", event="pull_request"), 0, "WAIT no CI run on main has started")):
        n = Rig(tmp / f"evidence-{name}")
        n.touch("evidence", "no")
        setup(n)
        rc, out = n.go()
        if rc != want_rc or want not in out or n.calls() or n.posted() or n.open_issues():
            problems.append(f"{name}: evidence not yes should end {want_rc} with '{want}', no deploy and no halt: {rc} {out[-300:]}")
        if [c for c in n.lines("evidence-calls.jsonl") if len(c) == 1] != [[n.to]]:
            problems.append(f"{name}: the evidence gate should be asked about main's head: {n.lines('evidence-calls.jsonl')}")
    return problems


PLAN_SAID = "PLAN stack-unit,edited-migration:crates/fbx-io/migrations/V1__journal.sql\nstack-unit: the task 'The stack's unit' changes on the host\nedited-migration:crates/fbx-io/migrations/V1__journal.sql: crates/fbx-io/migrations/V1__journal.sql is edited, a released migration never changes\n"
PLAN_NAMES = "stack-unit,edited-migration:crates/fbx-io/migrations/V1__journal.sql"


def plan_needed(tmp):
    problems = []
    r = Rig(tmp / "plan")
    r.touch("auto-said", PLAN_SAID)
    r.touch("auto-rc", "3")
    rc, out = r.go()
    issues = r.open_issues()
    if rc != 1 or r.calls() or r.posted() or len(issues) != 1 or f"PLAN {PLAN_NAMES}" not in out.splitlines() or "changes on the host" in out:
        problems.append(f"a PLAN answer should print the names line alone, stop with exit 1, one issue and no deploy: {rc} {len(issues)} {out[-300:]}")
    else:
        i = issues[0]
        if not i["title"].startswith("deploy-halt (plan):") or i["labels"] != ["deploy-halt"] or f"stops: {PLAN_NAMES}\n" not in i["body"] \
                or f"gh workflow run deploy-pilot.yml --ref main -f accept='{PLAN_NAMES}'" not in i["body"] \
                or "stack-unit: the task 'The stack's unit' changes on the host" not in i["body"] or "a released migration never changes" not in i["body"]:
            problems.append(f"the plan halt should quote the names line, each explanation and the one command that clears them: {i}")
    if [c for c in r.lines("evidence-calls.jsonl") if c[0] == "needs-snapshots"]:
        problems.append(f"a PLAN answer should stop before needs-snapshots: {r.lines('evidence-calls.jsonl')}")
    for label, said in (("quote", "PLAN tasks:'sshd',$(reboot)\ntasks:'sshd': x\n$(reboot): y\n"),
                        ("one-line", "PLAN stack-unit (the unit changes); chrony (chrony changes)\n"),
                        ("unexplained", "PLAN stack-unit,chrony\nstack-unit: the unit changes\n")):
        q = Rig(tmp / f"plan-{label}")
        q.touch("auto-said", said)
        q.touch("auto-rc", "3")
        rc, out = q.go()
        issues = q.open_issues()
        if rc != 1 or q.calls() or len(issues) != 1 or not issues[0]["title"].startswith("deploy-halt (input)") or "reboot" in issues[0]["body"] or "sshd" in issues[0]["body"] or "chrony" in issues[0]["body"]:
            problems.append(f"{label}: a PLAN answer outside the names-line contract should open an input halt that quotes none of it: {rc} {issues} {out[-300:]}")
    e = Rig(tmp / "input-error")
    e.touch("auto-said", "the input builder broke at 10.20.30.40 for account 688090942172")
    e.touch("auto-rc", "2")
    rc, out = e.go()
    issues = e.open_issues()
    if rc != 1 or e.calls() or len(issues) != 1 or not issues[0]["title"].startswith("deploy-halt (input)"):
        problems.append(f"an input builder error should open one deploy-halt issue and deploy nothing: {rc} {out[-300:]}")
    elif "input builder broke" in issues[0]["body"] + out or "reason: input-error" not in issues[0]["body"]:
        problems.append(f"the input halt and the log should carry the reason code, not the builder's output: {issues[0]['body']} {out[-300:]}")
    o = Rig(tmp / "order")
    rc, out = o.go()
    if rc != 0 or o.order() != ["runs", "auto_input", "evidence needs-snapshots", "evidence gate"]:
        problems.append(f"a stack deploy should confirm the release, class the change, then ask needs-snapshots and the gate: {rc} {o.order()} {out[-300:]}")
    return problems


def stack_success(tmp):
    problems = []
    r = Rig(tmp / "stack")
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 1 or "PASS" not in out or "AUTO stack" not in out.splitlines():
        return [f"a green stack rollout should print AUTO stack and end 0 after one rollout call: {rc} {len(calls)} {out[-400:]}"]
    c = calls[0]
    m = ROLLOUT_ID.fullmatch(c["argv"][0])
    if not m or m.group(1) != r.to[:8] or c["argv"][1:3] != ["all", r.to] or c["argv"][4:] != ["--wait"]:
        problems.append(f"the rollout should be '<auto id> all <main's head> <input> --wait': {c['argv']}")
    if str(r.checkout) in c["argv"][3] or not c["argv"][3].startswith(str(r.tmp / "runner")):
        problems.append(f"the input file should live outside the checkout, under the runner's temp: {c['argv'][3]}")
    if c["head"] != r.to or c["dirty"] or c["release"] != r.release or c["profile"] != "fbx-pilot" or c["agent"] or c["input"]["from"] != r.release:
        problems.append(f"the rollout should run in a clean checkout at main's head, with FBX_PILOT_RELEASE and from the release, AWS_PROFILE fbx-pilot and no agent: {c}")
    if [x for x in r.lines("auto-input-calls.jsonl")] != [[r.release, r.to, c["argv"][3]]]:
        problems.append(f"auto_input.py should be called once with the release, main's head and the out file: {r.lines('auto-input-calls.jsonl')}")
    deps = deployment_states(r)
    if len(deps) != 1 or deps[0][0] != r.to or deps[0][1] != ["in_progress", "success"] or deps[0][2][-1] != f"stack {c['argv'][0]}":
        problems.append(f"the deploy should record one deployment of main's head, in progress then success with the rollout id: {deps}")
    d = r.state()["deployments"][0] if r.state()["deployments"] else {}
    if d.get("payload", {}).get("rollout") != c["argv"][0]:
        problems.append(f"the deployment's payload should name the rollout id: {d}")
    if r.open_issues() or not (r.tmp / "logs" / f"{c['argv'][0]}.log").exists():
        problems.append("a green rollout should open no issue and keep its log on the runner")
    idles = r.calls("pilot-rollout.sh idle")
    if not idles or idles[0]["argv"] != [r.calls("pilot-rollout.sh")[0]["argv"][0], "idle"] or idles[0]["profile"] != "fbx-pilot" or idles[0]["agent"]:
        problems.append(f"the run should ask pilot-rollout.sh '<its rollout id> idle' first, as fbx-pilot and with no agent: {idles}")
    rc, out = r.go()
    if rc != 0 or "nothing to deploy" not in out or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"the next run should find main's head deployed: {rc} {out[-300:]}")
    nxt = r.advance()
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 2 or calls[1]["release"] != r.state()["deployments"][0]["sha"] or calls[1]["argv"][2] != nxt:
        problems.append(f"the next merge should deploy from the last successful deployment, not the pointer file: {rc} {calls[-1:]} {out[-300:]}")
    o = Rig(tmp / "only-listed-tools")
    only = o.tmp / "only"
    only.mkdir()
    for tool in TOOLS:
        (only / tool).symlink_to(shutil.which(tool))
    (only / "gh").symlink_to(o.bin / "gh")
    rc, out = o.go(path=str(only))
    if rc != 0 or len(o.calls("pilot-rollout.sh")) != 1:
        problems.append(f"the script should need no tool beyond its listed ones: {rc} {out[-300:]}")
    return problems


RAW = "raw: the host answered from 10.9.8.7 with key AKIAABCDEFGHIJKLMNOP\n"
FAILING = "FAIL W8: these AWS credentials are account 688090942172 at 10.1.2.3, key ghs_abcdef0123456789 for ops@example.com\n"
SECRETS = ("688090942172", "10.1.2.3", "10.9.8.7", "AKIAABCDEFGHIJKLMNOP", "ghs_abcdef0123456789", "ops@example.com")


def steps_of_the_rollout_script():
    text = (ROOT / "deploy" / "aws" / "pilot-rollout.sh").read_text()
    block = text[text.rindex('case "$step" in'):]
    block = block[:block.index("\nesac")]
    return set(re.findall(r"^  ([A-Za-z0-9-]+)\)", block, re.M))


def step_lines_only_for_real_steps(tmp):
    problems = []
    listed = re.search(r'^step_ids=" ([A-Za-z0-9 -]+) "$', SCRIPT.read_text(), re.M)
    steps = steps_of_the_rollout_script()
    if not listed or len(steps) < 20:
        return [f"auto-deploy.sh should hold one step_ids line and pilot-rollout.sh its step dispatch: {bool(listed)} {sorted(steps)}"]
    allowed = set(listed.group(1).split())
    if steps - allowed:
        problems.append(f"steps pilot-rollout.sh has that auto-deploy.sh's allowlist lacks: {sorted(steps - allowed)}")
    if allowed - steps - {"page-release"}:
        problems.append(f"allowlisted step ids that neither pilot-rollout.sh nor page-release.sh has: {sorted(allowed - steps - {'page-release'})}")
    r = Rig(tmp / "allowlist")
    r.touch("pilot-rollout-out", "PASS U1: ok\nFAIL secretvalue: x\nSTOP hunter2-token: exit 1\nSKIP C1: W1 has ended\nPASS all: rollout done\n")
    rc, out = r.go()
    if rc != 0 or "secretvalue" in out or "hunter2" in out or not {"U1 PASS", "C1 SKIP", "all PASS"} <= set(out.splitlines()):
        problems.append(f"only lines of real step ids should reach the Actions log: {rc} {out[-400:]}")
    return problems


def stack_failure(tmp):
    problems = []
    r = Rig(tmp / "failure")
    r.touch("pilot-rollout-out", "PASS U1: ok\n" + RAW + FAILING + "STOP W8: exit 1; the journal shows where\n")
    r.touch("pilot-rollout-rc", "1")
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 1 or len(calls) != 1 or calls[0]["argv"][1] != "all":
        problems.append(f"a failed rollout should end 1 after one rollout call and no other step: {rc} {[c['argv'] for c in calls]} {out[-300:]}")
    deps = deployment_states(r)
    if len(deps) != 1 or deps[0][1] != ["in_progress", "failure"]:
        problems.append(f"a failed rollout should record in progress, then failure: {deps}")
    rid = calls[0]["argv"][0] if calls else "?"
    if "raw:" in out or "AWS credentials" in out or "the journal" in out or not {"U1 PASS", "W8 FAIL", "W8 STOP exit 1"} <= set(out.splitlines()) or any(s in out for s in SECRETS):
        problems.append(f"the Actions log should carry only '<step> PASS|FAIL|STOP [exit n]' from the rollout and no free text: {out}")
    log = r.tmp / "logs" / f"{rid}.log"
    if not log.exists() or RAW not in log.read_text() or FAILING not in log.read_text() or oct(log.stat().st_mode & 0o777) != "0o600" or oct(log.parent.stat().st_mode & 0o777) != "0o700":
        problems.append(f"the full log should stay on the runner, mode 600 in a 700 directory: {log}")
    issues = r.open_issues()
    if len(issues) != 1:
        return problems + [f"a failed rollout should open one deploy-halt issue: {issues}"]
    body, title = issues[0]["body"], issues[0]["title"]
    if not title.startswith("deploy-halt (failed)") or f"[rollout {rid}]" not in title or "failing step: W8\n" not in body or "reason: rollout-failed (exit 1)\n" not in body \
            or f"{rid}.log" not in body or "https://github.com/owner/repo/actions/runs/4242" not in body or "Nothing was rolled back" not in body:
        problems.append(f"the halt should carry the rollout id, the failing step, a reason code, the run link and the log path: {title} {body}")
    if "AWS credentials" in body or "raw:" in body or any(s in body + title for s in SECRETS):
        problems.append(f"the halt copies the rollout's output: {body}")
    rc, out = r.go()
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"after a failure the next run should stop on the open halt, never retry: {rc} {out[-200:]}")
    b = Rig(tmp / "breach")
    b.touch("pilot-rollout-out", "CLOSED all: rollout x is closed with a records snapshot breach at F2 (exit 46); not a pass\n")
    b.touch("pilot-rollout-rc", "46")
    rc, out = b.go()
    if rc != 1 or [d[1] for d in deployment_states(b)] != [["in_progress", "failure"]] or len(b.open_issues()) != 1 or "reason: snapshot-breach (exit 46)" not in b.open_issues()[0]["body"]:
        problems.append(f"an F1-F3 breach (exit 46) should be a failure with a deploy-halt issue: {rc} {deployment_states(b)} {out[-300:]}")
    t = Rig(tmp / "log-broken")
    t.touch("pilot-rollout-kill-tee")
    rc, out = t.go()
    issues = t.open_issues()
    if rc != 1 or [d[1] for d in deployment_states(t)] != [["in_progress", "failure"]] or len(issues) != 1 or "reason: log-write-failed" not in issues[0]["body"]:
        problems.append(f"a log that could not be written should be a failure even when the rollout ends 0: {rc} {deployment_states(t)} {out[-300:]}")
    return problems


def page_path(tmp):
    problems = []
    r = Rig(tmp / "page", page=True)
    r.deployed(r.release)
    r.touch("auto-said", "AUTO page")
    rc, out = r.go()
    pages, stacks = r.calls("page-release.sh"), r.calls("pilot-rollout.sh")
    if rc != 0 or len(pages) != 1 or pages[0]["argv"] != [r.to] or stacks or pages[0]["head"] != r.to or pages[0]["dirty"]:
        problems.append(f"AUTO page should run page-release.sh on main's head from a clean checkout, and no rollout: {rc} {pages} {stacks} {out[-300:]}")
    calls = r.lines("evidence-calls.jsonl")
    if calls != [["page", r.to, r.release, r.release]]:
        problems.append(f"AUTO page should ask only the page evidence, with the exchange and page releases, and never needs-snapshots or the full gate: {calls}")
    deps = deployment_states(r)
    if len(deps) != 2 or deps[-1][1] != ["in_progress", "success"] or not (deps[-1][2][-1] or "").startswith("page auto-"):
        problems.append(f"a page deploy should record its deployment as page: {deps}")
    r.touch("auto-said", "AUTO stack")
    r.advance()
    rc, out = r.go()
    stacks = r.calls("pilot-rollout.sh")
    if rc != 0 or len(stacks) != 1 or stacks[0]["release"] != r.release or stacks[0]["input"]["from"] != r.release:
        problems.append(f"after a page deploy the next stack deploy should start from the last stack release, whose images the host runs: {rc} {stacks} {out[-300:]}")
    inputs = r.lines("auto-input-calls.jsonl")
    if len(inputs) != 2 or "--page-live" in inputs[0] or "--page-live" not in inputs[1]:
        problems.append(f"the stack deploy after a live page release should tell auto_input.py --page-live, and only then: {inputs}")
    w = Rig(tmp / "page-wait", page=True)
    w.deployed(w.release)
    w.touch("auto-said", "AUTO page")
    w.touch("page-evidence", "no")
    w.run("ci.yml", w.to, status="in_progress", conclusion=None)
    rc, out = w.go()
    if rc != 0 or "WAIT CI run 8000 on" not in out or w.calls() or len(w.state()["deployments"]) != 1:
        problems.append(f"page evidence not yet there with CI running should print WAIT and deploy nothing: {rc} {out[-300:]}")
    full = Rig(tmp / "page-full", page=True)
    full.deployed(full.release)
    full.touch("auto-said", "AUTO page")
    full.touch("page-evidence", "full")
    rc, out = full.go()
    if rc != 0 or full.calls("page-release.sh") or len(full.calls("pilot-rollout.sh")) != 1 or "evidence needs-snapshots" not in full.order():
        problems.append(f"page evidence that needs the full path should deploy as a stack, through needs-snapshots and the gate, without page-release.sh: {rc} {full.order()} {out[-300:]}")
    a = Rig(tmp / "page-absent")
    a.touch("auto-said", "AUTO page")
    rc, out = a.go()
    if rc != 0 or len(a.calls("pilot-rollout.sh")) != 1 or not deployment_states(a)[0][2][-1].startswith("stack "):
        problems.append(f"AUTO page with no page-release.sh should fall back to the stack path: {rc} {out[-300:]}")
    t = Rig(tmp / "page-three", page=True)
    t.touch("auto-said", "AUTO page")
    t.touch("page-release-rc", "3")
    rc, out = t.go()
    pages, stacks = t.calls("page-release.sh"), t.calls("pilot-rollout.sh")
    if rc != 0 or len(pages) != 1 or len(stacks) != 1 or stacks[0]["argv"][2] != t.to:
        problems.append(f"page-release.sh exit 3 with no new snapshot run needed and CI green should deploy one stack rollout: {rc} {out[-300:]}")
    if t.order()[-2:] != ["evidence needs-snapshots", "evidence gate"] or [d[1] for d in deployment_states(t)] != [["in_progress", "inactive"], ["in_progress", "success"]] \
            or not deployment_states(t)[1][2][-1].startswith("stack "):
        problems.append(f"the fallback should leave the page deployment inactive, pass needs-snapshots and the gate, then record its own stack deployment: {t.order()} {deployment_states(t)}")
    n = Rig(tmp / "page-three-snapshots", page=True)
    n.touch("auto-said", "AUTO page")
    n.touch("page-release-rc", "3")
    n.touch("needs", "yes Cargo.lock changed")
    rc, out = n.go()
    if rc != 0 or n.calls("pilot-rollout.sh") or n.state()["dispatches"] != [{"workflow": "upgrade-snapshots.yml", "ref": "main"}] \
            or "WAIT upgrade-snapshots started" not in out.splitlines() or [d[1] for d in deployment_states(n)] != [["in_progress", "inactive"]] or n.open_issues():
        problems.append(f"the fallback with a new snapshot run needed should start one, print WAIT and record and roll out nothing more: {rc} {deployment_states(n)} {out[-300:]}")
    g = Rig(tmp / "page-three-ci", page=True)
    g.touch("auto-said", "AUTO page")
    g.touch("page-release-rc", "3")
    g.touch("evidence", "no")
    g.run("ci.yml", g.to, conclusion="failure")
    rc, out = g.go()
    if rc != 1 or g.calls("pilot-rollout.sh") or [d[1] for d in deployment_states(g)] != [["in_progress", "inactive"]] or g.open_issues():
        problems.append(f"the fallback with failed CI should end 1 with no stack rollout, record or halt: {rc} {deployment_states(g)} {out[-300:]}")
    for code, mark, reason in (("1", "deploy-halt (failed): page rollout", "page-failed"), ("2", "a person now", "page-lock-held"), ("130", "deploy-halt (failed): page rollout", "interrupted")):
        f = Rig(tmp / f"page-{code}", page=True)
        f.touch("auto-said", "AUTO page")
        f.touch("page-release-out", "FAIL page-release: the new page failed its proof\n")
        f.touch("page-release-rc", code)
        rc, out = f.go()
        issues = f.open_issues()
        if rc != 1 or f.calls("pilot-rollout.sh") or len(issues) != 1 or mark not in issues[0]["title"] or f"reason: {reason} (exit {code})" not in issues[0]["body"] \
                or [d[1] for d in deployment_states(f)] != [["in_progress", "failure"]]:
            problems.append(f"page-release.sh exit {code} should record a failure and open a deploy-halt issue marked '{mark}' with reason {reason}, with no rollout: {rc} {[i['title'] for i in issues]} {out[-300:]}")
    return problems


def unresolved_deployments_block(tmp):
    problems = []
    rid = "auto-20261225-010203-abcdef12"
    for state in ("in_progress", "failure", "error"):
        r = Rig(tmp / f"unresolved-{state}")
        r.deployed(r.release)
        r.deployed(r.to, states=("in_progress",) if state == "in_progress" else ("in_progress", state), rollout=rid)
        rc, out = r.go()
        issues = r.open_issues()
        if rc != 1 or r.calls() or r.lines("evidence-calls.jsonl") or len(issues) != 1 or f"[rollout {rid}]" not in issues[0]["title"] \
                or not issues[0]["title"].startswith("deploy-halt (host unknown)") or "reason: host-unknown" not in issues[0]["body"]:
            problems.append(f"{state}: a newest deployment with no halt issue for its rollout should open one naming it and deploy nothing: {rc} {issues} {out[-300:]}")
        rc, out = r.go()
        if rc != 0 or r.calls() or len(r.state()["issues"]) != 1:
            problems.append(f"{state}: the run after that should stop quietly on the open halt and open no second one: {rc} {out[-200:]}")
        st = r.state()
        st["issues"][0]["state"] = "closed"
        r.save(st)
        rc, out = r.go()
        if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or r.open_issues():
            problems.append(f"{state}: once a person closed the halt for that rollout the next run should go on: {rc} {out[-300:]}")
    k = Rig(tmp / "killed")
    k.touch("pilot-rollout-hold")
    p = subprocess.Popen(["bash", str(k.checkout / "deploy" / "aws" / "auto-deploy.sh")], env=k.env(), cwd=k.checkout,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    end = time.monotonic() + 60
    while not (k.fake / "pilot-rollout-started").exists() and p.poll() is None and time.monotonic() < end:
        time.sleep(0.1)
    started = (k.fake / "pilot-rollout-started").exists()
    os.killpg(p.pid, signal.SIGKILL)
    p.wait(timeout=30)
    (k.fake / "pilot-rollout-hold").unlink()
    deps = deployment_states(k)
    if not started or [d[1] for d in deps] != [["in_progress"]]:
        return problems + [f"the killed run should leave its deployment in progress: started {started} {deps}"]
    rid = k.calls("pilot-rollout.sh")[0]["argv"][0]
    rc, out = k.go()
    issues = k.open_issues()
    if rc != 1 or len(k.calls("pilot-rollout.sh")) != 1 or len(issues) != 1 or f"[rollout {rid}]" not in issues[0]["title"]:
        problems.append(f"a run that died after recording in progress should block the next run with a deploy-halt naming {rid}: {rc} {issues} {out[-300:]}")
    f = Rig(tmp / "died-after-failure")
    f.touch("pilot-rollout-rc", "1")
    f.touch("gh-fail-issue-create")
    rc, out = f.go()
    if rc != 1 or [d[1] for d in deployment_states(f)] != [["in_progress", "failure"]] or f.state()["issues"]:
        problems.append(f"the set-up should record a failure and fail to open its issue: {rc} {deployment_states(f)} {out[-200:]}")
    (f.fake / "gh-fail-issue-create").unlink()
    rid = f.calls("pilot-rollout.sh")[0]["argv"][0] if f.calls("pilot-rollout.sh") else "?"
    rc, out = f.go()
    issues = f.open_issues()
    if rc != 1 or len(f.calls("pilot-rollout.sh")) != 1 or len(issues) != 1 or f"[rollout {rid}]" not in issues[0]["title"]:
        problems.append(f"a failure recorded with no issue (the runner died first) should block the next run with a halt naming {rid}: {rc} {issues} {out[-300:]}")
    return problems


def page_state_after_a_resolved_failure(tmp):
    problems = []
    for name, history, host, flagged in (("history-page-host-none", "page", "PAGE none\n", False),
                                         ("history-stack-host-live", "stack", "PAGE live " + "3" * 40 + "\n", True)):
        r = Rig(tmp / f"resolved-{name}")
        r.deployed(r.release)
        if history == "page":
            r.deployed(r.release, kind="page", rollout="auto-page")
        r.deployed(r.release, states=("in_progress", "failure"), rollout="auto-failed")
        r.issue("deploy-halt (failed): stack rollout exited 1 at W8 [rollout auto-failed]", state="closed")
        r.touch("page-state-out", host)
        rc, out = r.go()
        inputs = r.lines("auto-input-calls.jsonl")
        asked = r.calls("pilot-rollout.sh page-state")
        if rc != 0 or len(asked) != 1 or asked[0]["profile"] != "fbx-pilot" or not inputs or ("--page-live" in inputs[-1]) != flagged:
            problems.append(f"{name}: after a failure a person resolved, --page-live should follow the host's page state, not the history: {rc} {asked} {inputs} {out[-300:]}")
    k = Rig(tmp / "resolved-unread")
    k.deployed(k.release)
    k.deployed(k.release, states=("in_progress", "failure"), rollout="auto-failed")
    k.issue("deploy-halt (failed): x [rollout auto-failed]", state="closed")
    k.touch("page-state-out", "FAIL page-state: the host's facts.sh exited non-zero\n")
    k.touch("page-state-rc", "1")
    rc, out = k.go()
    if rc != 1 or k.calls() or k.lines("auto-input-calls.jsonl") or "facts.sh" in out:
        problems.append(f"a host page state that cannot be read after a resolved failure should end the run 1 before classing: {rc} {out[-300:]}")
    s = Rig(tmp / "resolved-not-needed")
    s.deployed(s.release)
    rc, out = s.go()
    if rc != 0 or s.calls("pilot-rollout.sh page-state"):
        problems.append(f"with a successful newest deployment the page state comes from the history and the host is not asked: {rc} {s.calls('pilot-rollout.sh page-state')}")
    return problems


def desktop_conditions_wait(tmp):
    problems = []
    for n, (reason, code) in enumerate((("it is 1100 in Sydney, between 10:30 and 13:30, when Timeshift runs on this box", "timeshift-window"),
                                        ("a timeshift process is running on this box", "timeshift"),
                                        ("io pressure avg60 is 25.00 on this box, not under 20", "io-pressure"),
                                        ("containers are running on this box: some-other-stack-web-1", "containers"),
                                        ("the rollout's longest path, 9425 s, from 0900 would reach 1030 in Sydney, when Timeshift runs on this box", "horizon"),
                                        ("something the script has not met", "busy"))):
        r = Rig(tmp / f"wait-{n}", page=True)
        r.touch("idle-out", f"WAIT {reason}\n")
        r.touch("idle-rc", "3")
        rc, out = r.go()
        if rc != 0 or f"WAIT idle {code}" not in out.splitlines() or reason in out or "some-other-stack" in out or r.calls("pilot-rollout.sh") or r.calls("page-release.sh") or r.state()["deployments"] or r.open_issues():
            problems.append(f"a box that is not idle ({reason}) should print 'WAIT idle {code}', no free text, and exit 0 with no rollout, no deployment and no issue: {rc} {out[-300:]}")
        if not r.lines("auto-input-calls.jsonl") or len(r.calls("pilot-rollout.sh idle")) != 1:
            problems.append(f"the idle question comes after the input and before anything is recorded: {r.calls()}")
    p = Rig(tmp / "wait-page", page=True)
    p.touch("auto-said", "AUTO page")
    p.touch("idle-out", "WAIT a timeshift process is running on this box\n")
    p.touch("idle-rc", "3")
    rc, out = p.go()
    if rc != 0 or p.calls("page-release.sh") or p.state()["deployments"]:
        problems.append(f"the page path should wait on a busy box too: {rc} {out[-200:]}")
    b = Rig(tmp / "idle-broken")
    b.touch("idle-out", "these AWS credentials are account 1, not the pilot's\n")
    b.touch("idle-rc", "1")
    rc, out = b.go()
    if rc != 1 or b.calls("pilot-rollout.sh") or b.state()["deployments"]:
        problems.append(f"an idle step that cannot answer should fail the run before anything is recorded: {rc} {out[-200:]}")
    return problems


def refusals_fail_hard(tmp):
    problems = []
    r = Rig(tmp / "args")
    rc, out = r.go(args=("now",))
    if rc != 2 or "usage" not in out or r.state()["calls"]:
        problems.append(f"an argument should be refused with usage before any call: {rc} {out[-200:]}")
    nogh = r.tmp / "nogh"
    nogh.mkdir()
    for tool in TOOLS:
        (nogh / tool).symlink_to(shutil.which(tool))
    rc, out = r.go(path=str(nogh))
    if rc != 1 or "gh is required" not in out or r.state()["calls"]:
        problems.append(f"a missing gh should fail hard before any work: {rc} {out[-200:]}")
    d = Rig(tmp / "down")
    d.touch("gh-down")
    rc, out = d.go()
    if rc == 0 or d.calls() or "Server Error" in out:
        problems.append(f"GitHub not answering should fail the run with no free text from gh, not deploy or pass: {rc} {out[-200:]}")
    return problems


def bootstrap_needs_the_host(tmp):
    problems = []
    r = Rig(tmp / "bootstrap")
    rc, out = r.go()
    runs = r.calls("pilot-rollout.sh runs")
    if rc != 0 or len(runs) != 1 or runs[0]["argv"][1:] != ["runs", r.release] or runs[0]["profile"] != "fbx-pilot" or runs[0]["agent"] or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"with no deployment recorded, the pointer file's release should be confirmed by the host first, then deployed: {rc} {runs} {out[-300:]}")
    rc, out = r.go()
    if len(r.calls("pilot-rollout.sh runs")) != 1:
        problems.append(f"once a deployment is recorded the host is not asked again: {r.calls('pilot-rollout.sh runs')}")
    x = Rig(tmp / "bootstrap-differs")
    x.touch("needs", "yes Cargo.lock changed")
    x.touch("runs-out", "DIFFERS live is not the release: fbx-exchange runs sha256:abc at 10.1.2.3\n")
    x.touch("runs-rc", "3")
    rc, out = x.go()
    issues = x.open_issues()
    if rc != 1 or x.calls() or x.state()["dispatches"] or x.lines("auto-input-calls.jsonl") or x.lines("evidence-calls.jsonl") or len(issues) != 1 \
            or not issues[0]["title"].startswith("deploy-halt (bootstrap)") or "reason: bootstrap-unconfirmed" not in issues[0]["body"] \
            or "10.1.2.3" in issues[0]["body"] + out or "sha256:abc" in issues[0]["body"] + out:
        problems.append(f"a host that does not run the pointer file's release should halt with a fixed reason before any input, evidence or snapshot dispatch: {rc} {issues} {out[-300:]}")
    u = Rig(tmp / "bootstrap-unreachable")
    u.touch("runs-out", "FAIL runs: the host's facts.sh exited non-zero\n")
    u.touch("runs-rc", "1")
    rc, out = u.go()
    if rc != 1 or u.calls() or u.state()["dispatches"] or u.lines("auto-input-calls.jsonl") or u.state()["deployments"]:
        problems.append(f"a host that cannot be asked should fail the run closed, before anything else: {rc} {out[-300:]}")
    return problems


def real_missing():
    needed = [ROOT / "deploy" / "aws" / "rollout" / "auto_input.py", ROOT / "deploy" / "aws" / "pilot-settings.json"]
    missing = [str(p.relative_to(ROOT)) for p in needed if not p.is_file()]
    if "needs-snapshots" not in (HERE / "ci_release_evidence.py").read_text():
        missing.append("the needs-snapshots subcommand of check/ci_release_evidence.py")
    return missing


def evidenced(r):
    r.deployed(r.release)
    classes = __import__("tomllib").loads((r.seed / "check" / "ci_classes.toml").read_text())["classes"]
    r.run("ci.yml", r.to, event="schedule", jobs=sorted(set(classes["full"]) | {"changes", "docs", "ci-gate"}))
    r.run("upgrade-snapshots.yml", r.to, event="schedule", jobs=["upgrade-snapshots"])


def unit_and_chrony(seed):
    unit = seed / "deploy" / "aws" / "fbx-pilot.service"
    text = unit.read_text()
    if text.count("Description=") != 1:
        raise AssertionError("deploy/aws/fbx-pilot.service holds no single Description line")
    unit.write_text(text.replace("Description=", "Description=Renamed: ", 1))
    chrony = seed / "deploy" / "aws" / "chrony.host.conf"
    chrony.write_text(chrony.read_text() + "\n")


def integration_with_the_real_interfaces(tmp):
    missing = real_missing()
    if missing:
        print(f"integration_with_the_real_interfaces could not run: {', '.join(missing)} not in this tree")
        return [f"could not run: {', '.join(missing)} not in this tree; this case needs the evidence and input slices merged"]
    problems = []
    r = Rig(tmp / "integration", real=True)
    evidenced(r)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 1 or calls[0]["argv"][2] != r.to or calls[0]["input"]["from"] != r.release:
        return [f"with the real auto_input.py and needs-snapshots, a docs-only merge should deploy from the release: {rc} {[c['argv'] for c in calls]} {out[-600:]}"]
    kept = r.tmp / "logs" / f"{calls[0]['argv'][0]}.input.json"
    checked = subprocess.run([sys.executable, "-I", str(r.checkout / "deploy" / "aws" / "rollout" / "input.py"), str(kept)], capture_output=True, text=True)
    if checked.returncode != 0:
        problems.append(f"the real input builder's file should pass deploy/aws/rollout/input.py: {checked.stdout}{checked.stderr}")
    if [d[1] for d in deployment_states(r)][-1:] != [["in_progress", "success"]]:
        problems.append(f"the integration deploy should end recorded as success: {deployment_states(r)}")
    return problems


def integration_plan_then_accept(tmp):
    missing = real_missing()
    if missing:
        print(f"integration_plan_then_accept could not run: {', '.join(missing)} not in this tree")
        return [f"could not run: {', '.join(missing)} not in this tree; this case needs the evidence and input slices merged"]
    r = Rig(tmp / "integration-plan", real=True, real_change=unit_and_chrony)
    evidenced(r)
    rc, out = r.go()
    issues = r.open_issues()
    stops = [ln[len("stops: "):] for ln in (issues[0]["body"].splitlines() if issues else []) if ln.startswith("stops: ")]
    if rc != 1 or r.calls() or len(issues) != 1 or len(stops) != 1 or len(stops[0].split(",")) < 2 or "stack-unit" not in stops[0].split(","):
        return [f"the real auto_input.py should answer PLAN for a unit and chrony change, and the halt should list at least two bare stop names: {rc} {issues} {out[-600:]}"]
    names = stops[0]
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": ",".join(names.split(",")[:-1])})
    problems = []
    if rc != 1 or r.calls() or len(r.open_issues()) != 1 or r.open_issues()[0]["labels"] != ["deploy-halt"]:
        problems.append(f"a dispatch whose accept lacks one stop name should refuse and record no acceptance: {rc} {out[-300:]}")
    r.touch("idle-rc", "3")
    r.touch("idle-out", "WAIT 2 containers are running")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": names})
    if rc != 0 or r.calls() or "WAIT idle containers" not in out.splitlines() or [i["labels"] for i in r.open_issues()] != [["deploy-halt", "deploy-accepted"]]:
        return problems + [f"a dispatch with exactly the halt's stop names on a busy box should label the halt deploy-accepted and print WAIT: {rc} {r.state()['issues']} {out[-600:]}"]
    (r.fake / "idle-rc").unlink()
    (r.fake / "idle-out").unlink()
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 1 or calls[0]["argv"][2] != r.to or r.open_issues():
        return problems + [f"the next run with no accept input should deploy the accepted halt and close it: {rc} {[c['argv'] for c in calls]} {out[-600:]}"]
    kept = r.tmp / "logs" / f"{calls[0]['argv'][0]}.input.json"
    checked = subprocess.run([sys.executable, "-I", str(r.checkout / "deploy" / "aws" / "rollout" / "tasks.py"), str(kept), r.to], capture_output=True, text=True, cwd=r.checkout)
    if checked.returncode != 0:
        problems.append(f"the accepted input should pass the real tasks.py: {checked.stdout}{checked.stderr}")
    return problems



def expression(text, ctx):
    py = " ".join(text.split()).replace("&&", " and ").replace("||", " or ")
    py = re.sub(r"contains\(fromJSON\('(\[[^']*\])'\), (github(?:\.[a-z_]+)+)\)", lambda m: f"({m.group(2)} in {m.group(1)})", py)
    py = re.sub(r"\bgithub(?:\.[a-z_]+)+", lambda m: f"ctx[{m.group(0)!r}]", py)
    return eval(py, {"__builtins__": {}}, {"ctx": ctx})


def workflow_run(event, conclusion="success", branch="main", repo="owner/repo"):
    return {"github.ref": "refs/heads/main", "github.event_name": "workflow_run", "github.repository": "owner/repo",
            "github.event.workflow_run.conclusion": conclusion, "github.event.workflow_run.head_branch": branch,
            "github.event.workflow_run.head_repository.full_name": repo, "github.event.workflow_run.event": event}


def workflow_reads_only_main(tmp):
    problems = []
    w = yaml.safe_load(WORKFLOW.read_text())
    on = w.get("on", w.get(True))
    if set(on) != {"workflow_run", "schedule", "workflow_dispatch"}:
        problems.append(f"deploy-pilot.yml should run only on workflow_run, schedule and workflow_dispatch: {sorted(on)}")
    run = on.get("workflow_run") or {}
    if run.get("workflows") != ["ci", "upgrade-snapshots"] or run.get("types") != ["completed"] or run.get("branches") != ["main"] or set(run) != {"workflows", "types", "branches"}:
        problems.append(f"workflow_run should follow ci and upgrade-snapshots completing on main: {run}")
    if on.get("schedule") != [{"cron": "*/15 * * * *"}]:
        problems.append(f"a 15-minute schedule should compare main with the pilot even when an event is lost: {on.get('schedule')}")
    inputs = (on.get("workflow_dispatch") or {}).get("inputs") or {}
    if set(inputs) != {"accept"} or inputs["accept"].get("type") != "string" or inputs["accept"].get("default") != "":
        problems.append(f"a dispatch should take one string input, accept, empty by default: {inputs}")
    if w.get("permissions") != {}:
        problems.append(f"top permissions should be empty: {w.get('permissions')}")
    jobs = w.get("jobs") or {}
    if list(jobs) != ["deploy"]:
        return problems + [f"one job, deploy: {list(jobs)}"]
    j = jobs["deploy"]
    if j.get("runs-on") != "fbx-deploy" or j.get("environment") != {"name": "pilot", "deployment": False} \
            or j.get("concurrency") != {"group": "deploy-pilot", "cancel-in-progress": False}:
        problems.append(f"the job should run on fbx-deploy alone, in environment pilot without an automatic deployment, one at a time: {j.get('runs-on')} {j.get('environment')} {j.get('concurrency')}")
    if j.get("permissions") != {"actions": "write", "checks": "read", "contents": "read", "deployments": "write", "issues": "write"}:
        problems.append(f"the job should hold only actions write, checks read, contents read, deployments write and issues write: {j.get('permissions')}")
    steps = j.get("steps") or []
    if len(steps) != 2 or not PIN.fullmatch(str(steps[0].get("uses"))) or steps[0].get("with", {}).get("ref") != "refs/heads/main" or steps[0].get("with", {}).get("fetch-depth") != 0 \
            or steps[1].get("run") != "deploy/aws/auto-deploy.sh" or steps[1].get("env", {}).get("FBX_DEPLOY_ACCEPT") != "${{ inputs.accept }}":
        problems.append(f"the job should check out main with its whole history by a pinned action and run deploy/aws/auto-deploy.sh with accept passed through env: {steps}")
    for step in steps:
        if "${{" in str(step.get("run", "")):
            problems.append(f"a run line takes an expression, which a dispatch input could inject into: {step}")
    cond = str(j.get("if", ""))
    cases = [
        ("ci green on a push to main", workflow_run("push"), True),
        ("ci's nightly full run green on main", workflow_run("schedule"), True),
        ("upgrade-snapshots green after a dispatch on main", workflow_run("workflow_dispatch"), True),
        ("ci red on main", workflow_run("push", "failure"), False),
        ("ci cancelled on main", workflow_run("push", "cancelled"), False),
        ("ci green on a pull request", workflow_run("pull_request", branch="feature"), False),
        ("ci green on a fork's pull request from its main", workflow_run("pull_request", repo="someone/fork"), False),
        ("ci green on a same-repo pull request named main", workflow_run("pull_request"), False),
        ("ci green on pull_request_target", workflow_run("pull_request_target"), False),
        ("a green push run whose head is in another repository", workflow_run("push", repo="someone/fork"), False),
        ("a green run on another branch", workflow_run("push", branch="feature"), False),
        ("the 15-minute schedule", {"github.ref": "refs/heads/main", "github.event_name": "schedule"}, True),
        ("a dispatch on main", {"github.ref": "refs/heads/main", "github.event_name": "workflow_dispatch"}, True),
        ("a dispatch on another branch", {"github.ref": "refs/heads/feature", "github.event_name": "workflow_dispatch"}, False),
        ("a schedule read from another ref", {"github.ref": "refs/heads/feature", "github.event_name": "schedule"}, False),
    ]
    for what, ctx, want in cases:
        try:
            got = expression(cond, {**{k: "" for k in workflow_run("push")}, **ctx})
        except Exception as e:
            problems.append(f"the job's if could not be read: {e!r}: {cond}")
            break
        if got is not want:
            problems.append(f"{what}: the job's if gives {got}, not {want}")
    ci = yaml.safe_load(CI.read_text())
    ci_on = ci.get("on", ci.get(True))
    if ci.get("concurrency") != {"group": "ci-${{ github.event_name }}-${{ github.ref }}", "cancel-in-progress": "${{ github.event_name == 'pull_request' }}"}:
        problems.append(f"ci.yml should cancel only superseded pull request runs, so main's push runs queue and the newest pending one replaces the rest: {ci.get('concurrency')}")
    if ci_on.get("push") != {"branches": ["main"]} or "pull_request" not in ci_on:
        problems.append(f"ci.yml should still run on pull requests and on a push to main: {ci_on}")
    return problems


CASES = (halt_in_force, an_accepted_plan_deploys_after_its_wait, an_unlabelled_plan_halt_still_waits, an_acceptance_never_passes_another_halt,
         an_acceptance_main_outgrew_is_retired, acceptance_follows_the_pipeline_comment, a_hand_label_without_a_comment_does_not_accept,
         a_tabbed_body_that_says_accepted_does_not_accept, a_comment_from_another_login_is_ignored, a_crash_after_the_comment_leaves_a_hand_label_unaccepted,
         the_pipeline_bot_rest_comment_is_accepted, only_a_bot_with_the_pipeline_login_accepts, another_actor_accepts_only_its_bot_comment,
         comments_beyond_one_page_are_read, an_unreadable_comment_list_stops_the_run, a_comment_without_the_acceptance_record_does_not_accept,
         the_accepting_run_records_the_acceptance_deployment, an_acceptance_record_on_a_later_page_is_read, an_unreadable_acceptance_record_list_stops_the_run,
         a_crash_after_the_comment_before_the_record_leaves_no_acceptance, the_newest_plan_halt_supersedes_the_older,
         the_accepted_label_is_created_before_it_is_added, nothing_to_deploy, release_from_every_page, not_an_ancestor, snapshots_needed,
         evidence_pending_or_failed, plan_needed, stack_success,
         stack_failure, step_lines_only_for_real_steps, page_path, unresolved_deployments_block, page_state_after_a_resolved_failure,
         desktop_conditions_wait, refusals_fail_hard, bootstrap_needs_the_host,
         workflow_reads_only_main, integration_with_the_real_interfaces, integration_plan_then_accept)


def main():
    for tool in TOOLS:
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    for f in (SCRIPT, EVIDENCE_SH, WORKFLOW, CI):
        if not f.is_file():
            sys.exit(f"FAIL: {f} is missing")
    fails = 0
    with tempfile.TemporaryDirectory() as tmp:
        for case in CASES:
            try:
                problems = case(Path(tmp))
            except Exception as e:
                problems = [f"the case itself broke: {e!r}"]
            for p in problems:
                fails += 1
                print(f"FAIL {case.__name__}: {p}")
    if fails:
        sys.exit(f"{fails} failed")
    print(f"PASS: deploy/aws/auto-deploy.sh stops quietly on an open deploy-halt issue, reads open plan comments through REST and binds an accepted plan halt to the pipeline's own accepted-stops comment, its deploy-accepted label and its plan-acceptance deployment record, clears a hand-added label before the comment, records the acceptance before creating and adding the label, and passes a plan halt only with accept equal to its stops and no other halt open, closing older open plan halts as superseded; "
          f"halts on a newest deployment left failed, errored or in progress with no halt issue for its rollout, and goes on once a person closed it; finds the stack release across pages and never falls back once deployments exist; "
          f"refuses a release main never held; prints WAIT for pending evidence, a running or newly started snapshot run and a busy box, and ends 1 with no halt on failed evidence or a failed snapshot run, never starting one twice; "
          f"opens a plan halt with the command that clears it; deploys the stack or the page from a clean checkout, records each deployment in progress, then success or failure; "
          f"keeps the full log on the runner and only scrubbed step lines in the Actions log; a failure, a breach or a log that could not be written opens a halt with the rollout id, the step, a reason code, the run link and the log path and nothing more; "
          f"deploy-pilot.yml runs only for main; and it deploys a docs-only merge with the real auto_input.py and needs-snapshots ({len(CASES)} case families)")


if __name__ == "__main__":
    main()
