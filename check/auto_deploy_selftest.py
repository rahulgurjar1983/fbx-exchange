import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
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
TOOLS = ["awk", "bash", "chmod", "cp", "cut", "date", "dirname", "env", "git", "grep", "head", "mkdir", "mktemp", "mv", "paste", "python3", "rm", "sed", "tail", "tee", "tr"]
ISSUE_UPDATED = "2026-12-25T00:00:00Z"
IDENT = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid",
         "GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": "gc.auto", "GIT_CONFIG_VALUE_0": "0", "GIT_CONFIG_KEY_1": "maintenance.auto", "GIT_CONFIG_VALUE_1": "false"}

FAKE_GH = """#!{python} -I
import json, os, re, subprocess, sys
from urllib.parse import parse_qs, urlsplit
path = os.path.join(os.environ["FAKE"], "gh.json")
st = json.load(open(path))
args = sys.argv[1:]
st["calls"].append(args)
def save():
    json.dump(st, open(path, "w"))
def die(msg):
    save()
    print(msg, file=sys.stderr)
    sys.exit(1)
def flags(rest, allowed, most):
    pos, opts, i = [], {{}}, 0
    while i < len(rest):
        a = rest[i]
        if a.startswith("-"):
            if a not in allowed:
                die(f"unknown flag: {{a}}")
            if i + 1 >= len(rest):
                die(f"flag needs an argument: {{a}}")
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
    if state not in ("open", "closed", "all") or not o.get("json") or not set(fields) <= {{"number", "title", "body", "labels", "state", "updatedAt"}}:
        die("invalid --state or --json")
    rows = [dict(i, state=i["state"].upper()) for i in st["issues"] if ("label" not in o or o["label"] in i["labels"]) and state in ("all", i["state"])]
    save()
    print(json.dumps([{{f: i[f] for f in fields}} for i in rows][: int(o.get("limit", "30"))]))
elif args[:2] == ["issue", "create"]:
    pos, o = flags(args[2:], {{"--label": "label", "-l": "label", "--title": "title", "-t": "title", "--body-file": "body", "-F": "body"}}, 0)
    if os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-issue-create")):
        die("HTTP 502: Server Error")
    if "title" not in o or "body" not in o:
        die("must provide `--title` and `--body` (or `--fill`) when not running interactively")
    if "label" in o and o["label"] not in st.get("labels", {{}}):
        die(f"could not add label: '{{o['label']}}' does not exist")
    n = len(st["issues"]) + 1
    st["issues"].append({{"number": n, "title": o["title"], "body": open(o["body"]).read(), "labels": [o["label"]] if "label" in o else [], "state": "open", "comments": [], "updatedAt": "2026-12-25T00:00:00Z"}})
    save()
    print(f"https://github.com/owner/repo/issues/{{n}}")
elif args[:2] == ["issue", "close"]:
    pos, o = flags(args[2:], {{"--comment": "comment", "-c": "comment", "--reason": "reason", "-r": "reason"}}, 1)
    if os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-issue-close")):
        die("HTTP 502: Server Error")
    found = [i for i in st["issues"] if pos and str(i["number"]) == pos[0]]
    if not found:
        die("could not resolve to an issue")
    found[0]["state"] = "closed"
    if "comment" in o:
        found[0]["comments"].append(o["comment"])
    save()
elif args[:2] == ["label", "create"]:
    pos, i = [], 2
    while i < len(args):
        a = args[i]
        if a == "--force":
            i += 1
        elif a in ("--color", "--description", "-c", "-d"):
            if i + 1 >= len(args):
                die(f"flag needs an argument: {{a}}")
            i += 2
        elif a.startswith("-"):
            die(f"unknown flag: {{a}}")
        else:
            pos.append(a)
            i += 1
    if len(pos) != 1:
        die("label create needs one name")
    st.setdefault("labels", {{}})[pos[0]] = True
    save()
    print(f"https://github.com/owner/repo/labels/{{pos[0]}}")
elif args[:2] == ["workflow", "run"]:
    pos, o = flags(args[2:], {{"--ref": "ref", "-r": "ref"}}, 1)
    if pos != ["upgrade-snapshots.yml"]:
        die(f"could not find any workflows named {{pos}}")
    st["dispatches"].append({{"workflow": pos[0], "ref": o.get("ref")}})
    st["runs"].append({{"id": 7000 + len(st["runs"]), "workflow": pos[0], "head_sha": st["main"], "status": "queued", "conclusion": None, "event": "workflow_dispatch"}})
    save()
elif args[:1] == ["api"]:
    pos, o = flags(args[1:], {{"-X": "method", "--method": "method", "--input": "input"}}, 1)
    prefix = "repos/{{owner}}/{{repo}}/"
    if len(pos) != 1 or not pos[0].startswith(prefix):
        die(f"HTTP 404: Not Found ({{pos}})")
    method = o.get("method", "GET")
    u = urlsplit(pos[0][len(prefix):])
    q = {{k: v[0] for k, v in parse_qs(u.query).items()}}
    parts = u.path.split("/")
    body = json.load(open(o["input"])) if "input" in o else None
    if method == "GET" and parts == ["issues"] and set(q) <= {{"labels", "state", "per_page", "page"}} and "labels" in q and q.get("per_page") == "100" and q.get("state", "open") in ("open", "closed", "all"):
        n = int(q.get("page", "1"))
        if q["labels"] == "deploy-halt" and q.get("state", "open") == "open":
            st["open_halt_lists"] = st.get("open_halt_lists", 0) + 1
            trigger = os.path.join(os.environ["FAKE"], "halt-on-open-list")
            if os.path.exists(trigger) and str(st["open_halt_lists"]) == open(trigger).read().strip():
                num = len(st["issues"]) + 1
                st["issues"].append({{"number": num, "title": "deploy-halt (failed): opened during the run", "body": "", "labels": ["deploy-halt"], "state": "open", "comments": [], "updatedAt": "2026-12-25T00:00:00Z"}})
        all_rows = st.get("pulls", []) + st["issues"]
        rows = [i for i in all_rows if q["labels"] in i["labels"] and q.get("state", "open") in ("all", i["state"])]
        out = []
        for i in rows[(n - 1) * 100 : n * 100]:
            row = {{"number": i["number"], "title": i["title"], "body": i["body"], "state": i["state"],
                    "labels": [{{"name": x}} for x in i["labels"]]}}
            if "pull_request" in i:
                row["pull_request"] = i["pull_request"]
            out.append(row)
        save()
        print(json.dumps(out))
    elif method == "GET" and parts == ["deployments"] and set(q) == {{"environment", "per_page", "page"}} and q["environment"] == "pilot" and q["per_page"] == "100":
        n = int(q["page"])
        save()
        print(json.dumps([{{k: v for k, v in d.items() if k != "statuses"}} for d in list(reversed(st["deployments"]))[(n - 1) * 100 : n * 100]]))
    elif method == "GET" and len(parts) == 3 and parts[0] == "deployments" and parts[2] == "statuses" and q == {{"per_page": "100"}}:
        d = deployment(int(parts[1]))
        save()
        print(json.dumps(list(reversed(d["statuses"]))))
    elif method == "POST" and parts == ["deployments"] and not q:
        if not re.fullmatch(r"[0-9a-f]{{40}}", str(body.get("ref"))) or body.get("environment") != "pilot" or body.get("required_contexts") != [] or body.get("auto_merge") is not False:
            die(f"HTTP 422: the deployment is not for one commit in pilot with no required contexts and no auto merge: {{body}}")
        d = {{"id": 500 + len(st["deployments"]), "sha": body["ref"], "ref": body["ref"], "environment": "pilot", "task": body.get("task", "deploy"),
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
if (fake / "halt-on-launch").exists() and ((tool == "page-release.sh" and len(args) == 1) or (tool == "pilot-rollout.sh" and len(args) >= 2 and args[1] == "all")):
    gpath = fake / "gh.json"
    gstate = json.loads(gpath.read_text())
    gnum = len(gstate["issues"]) + 1
    gstate["issues"].append({"number": gnum, "title": "deploy-halt (failed): a person opened this during the rollout", "body": "", "labels": ["deploy-halt"], "state": "open", "comments": [], "updatedAt": "2026-12-25T00:00:00Z"})
    gpath.write_text(json.dumps(gstate))
if tool == "pilot-rollout.sh" and len(args) == 3 and args[1] == "runs":
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", args[0]) or not re.fullmatch(r"[0-9a-f]{40}", args[2]):
        sys.exit("usage: deploy/aws/pilot-rollout.sh <rollout id> runs <commit>")
    seen["tool"] = "pilot-rollout.sh runs"
    with open(fake / "calls.jsonl", "a") as f:
        f.write(json.dumps(seen) + "\\n")
    with open(fake / "order", "a") as f:
        f.write("runs\\n")
    if (fake / "move-head").exists():
        subprocess.run(["git", "-C", str(root), "checkout", "-q", "--detach", (fake / "move-head").read_text().strip()], check=True)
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
    if (fake / "replace-script").exists():
        (root / "deploy" / "aws" / "auto-deploy.sh").write_text("#!/usr/bin/env bash\\n" + 'touch "$FAKE/replaced"\\n' * 500)
else:
    if len(args) != 1:
        sys.exit("usage: deploy/aws/page-release.sh <commit>")
with open(fake / "calls.jsonl", "a") as f:
    f.write(json.dumps(seen) + "\\n")
name = tool.split(".")[0]
if name == "pilot-rollout" and (fake / "pilot-rollout-kill-tee").exists():
    log = os.path.join(os.environ.get("FBX_DEPLOY_STATE") or os.environ["FBX_DEPLOY_LOGS"], args[0] + ".log")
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

FAKE_AUTO_INPUT = """import json, os, re, subprocess, sys
from pathlib import Path
fake = Path(os.environ["FAKE"])
args = sys.argv[1:]
if (fake / "delete-journal").exists() and len(args) >= 2:
    target = os.path.join(os.environ.get("FBX_DEPLOY_STATE") or os.environ["FBX_DEPLOY_LOGS"], "accepted", args[1])
    try:
        os.unlink(target)
    except FileNotFoundError:
        pass
with open(fake / "auto-input-calls.jsonl", "a") as f:
    f.write(json.dumps(args) + "\\n")
with open(fake / "auto-input-heads.jsonl", "a") as f:
    f.write(json.dumps(subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()) + "\\n")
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
accept = None
if "--accept" in args:
    accept = args[args.index("--accept") + 1].split(",")
if accept is not None:
    never = sorted(n for n in accept if n.split(":")[0] in ("record-format", "launch-terms", "wipe", "sign-up") or n.startswith("unclassifiable"))
    if never:
        print("FAIL: " + ", ".join(never) + " can never be accepted (only a declared input with the owner's yes clears it)", file=sys.stderr)
        print("PLAN " + ",".join(accept))
        for n in accept:
            print(n + ": an absolute stop")
        sys.exit(3)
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
        self.save({"issues": [], "pulls": [], "deployments": [], "runs": [], "jobs": {}, "dispatches": [], "calls": [], "main": self.to,
                   "labels": {"deploy-halt": True}, "open_halt_lists": 0})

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

    def deployed(self, sha, kind="stack", states=("in_progress", "success"), rollout="auto-earlier", many=1):
        st = self.state()
        for _ in range(many):
            d = {"id": 500 + len(st["deployments"]), "sha": sha, "ref": sha, "environment": "pilot", "task": "deploy", "description": f"rollout {rollout}",
                 "payload": {"rollout": rollout}, "statuses": []}
            for s in states:
                d["statuses"].append({"state": s, "description": (f"{kind} {rollout}" if s == "success" else f"running {rollout}"), "environment": "pilot"})
            st["deployments"].append(d)
        self.save(st)

    def issue(self, title, state="open", body="", label="deploy-halt"):
        st = self.state()
        item = {"number": len(st["issues"]) + 1, "title": title, "body": body, "labels": [label], "state": state, "comments": [], "updatedAt": ISSUE_UPDATED}
        st["issues"].append(item)
        self.save(st)
        return item

    def pull_requests(self, count, start=1001):
        st = self.state()
        st["pulls"] = [{"number": start + k, "title": "deploy-halt (failed): a pull request is not an issue", "body": "", "labels": ["deploy-halt"],
                        "state": "open", "pull_request": {"url": f"https://api.github.com/repos/owner/repo/pulls/{start + k}"}}
                       for k in range(count)]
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
        env = {k: v for k, v in os.environ.items() if k not in ("AWS_PROFILE", "GH_TOKEN", "GITHUB_TOKEN", "FBX_DEPLOY_ACCEPT", "FBX_DEPLOY_STATE", "FBX_PILOT_RELEASE", "FBX_AUTO_DEPLOY_ROOT", "FBX_AUTO_DEPLOY_SELF")}
        env.update(IDENT)
        env.update({"PATH": path or f"{self.bin}:{os.environ['PATH']}", "FAKE": str(self.fake), "FAKE_ORIGIN": str(self.origin), "FBX_PILOT_CONFIG": str(self.tmp / "config"),
                    "FBX_DEPLOY_LOGS": str(self.tmp / "logs"), "FBX_DEPLOY_STATE": str(self.tmp / "logs"), "RUNNER_TEMP": str(self.tmp / "runner"),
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


SIMPLE_STOPS = "tasks:sshd,migration:V30"


def plan_body(commit):
    return f"stops: {SIMPLE_STOPS}\ncommit: {commit}\nreason: plan\n"


PLAN_TITLE = "deploy-plan (plan):"
PLAN_SAID_SIMPLE = f"PLAN {SIMPLE_STOPS}\ntasks:sshd: the task changes on the host\nmigration:V30: a released migration changed\n"


def journal_path(rig, sha=None):
    return rig.tmp / "logs" / "accepted" / (sha or rig.to)


def accepted_files(rig):
    d = rig.tmp / "logs" / "accepted"
    return sorted(p.name for p in d.iterdir()) if d.exists() else []


def write_journal(rig, sha=None, names=SIMPLE_STOPS, run_id="4242", when="2026-12-26T00:00:00Z"):
    d = rig.tmp / "logs" / "accepted"
    d.mkdir(parents=True, exist_ok=True)
    (rig.tmp / "logs").chmod(0o700)
    d.chmod(0o700)
    f = d / (sha or rig.to)
    f.write_text(f"{names} {run_id} {when}\n")
    f.chmod(0o600)
    return f


def closed_calls(rig, number):
    return [c for c in rig.state()["calls"] if c[:3] == ["issue", "close", str(number)]]


def open_halt_list_calls(rig):
    return [c for c in rig.state()["calls"] if c[:1] == ["api"] and "labels=deploy-halt" in c[1] and "state=open" in c[1]]


def halt_in_force(tmp):
    problems = []
    r = Rig(tmp / "halt")
    r.issue("deploy-halt (failed): stack rollout exited 1 at W8 [rollout auto-x]")
    r.deployed(r.release, rollout="auto-x")
    rc, out = r.go()
    if rc != 0 or "deploy-halt issue #1" not in out or r.calls() or r.posted() or r.lines("evidence-calls.jsonl") or r.lines("auto-input-calls.jsonl") or len(r.state()["deployments"]) != 1:
        problems.append(f"an open deploy-halt issue should stop the run quietly before any evidence, input or deploy: {rc} {out[-300:]}")
    closed = Rig(tmp / "halt-closed")
    closed.issue("deploy-halt (failed): an old one [rollout auto-old]", state="closed")
    rc, out = closed.go()
    if rc != 0 or len(closed.calls("pilot-rollout.sh")) != 1:
        problems.append(f"a closed deploy-halt issue should not stop a deploy: {rc} {out[-300:]}")
    return problems


def an_open_halt_blocks_even_with_a_valid_acceptance(tmp):
    problems = []
    r = Rig(tmp / "open-halt-accept")
    r.deployed(r.release)
    r.issue("deploy-halt (failed): stack rollout exited 1 at W8 [rollout auto-x]")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{SIMPLE_STOPS}"})
    if rc != 0 or "deploy-halt issue #1" not in out or r.calls() or r.posted() or r.lines("evidence-calls.jsonl") or r.lines("auto-input-calls.jsonl") \
            or len(r.state()["deployments"]) != 1 or accepted_files(r) or r.state()["issues"][0]["state"] != "open":
        problems.append(f"an open deploy-halt issue should block a dispatch with a valid acceptance and journal nothing: {rc} {out[-300:]} {accepted_files(r)}")
    return problems


def a_halt_opened_between_classification_and_launch_stops_the_page_launch(tmp):
    problems = []
    r = Rig(tmp / "halt-page-mid", page=True)
    r.deployed(r.release)
    r.touch("auto-said", "AUTO page")
    r.touch("halt-on-open-list", "2")
    rc, out = r.go()
    deps = deployment_states(r)
    if rc != 1 or "deploy-halt" not in out or r.calls("page-release.sh") or r.calls("pilot-rollout.sh") \
            or len(deps) != 2 or deps[-1][1] != ["in_progress", "inactive"] or not r.open_issues():
        problems.append(f"a halt opened between classification and the page launch should stop the run before page-release.sh and mark the page deployment inactive: {rc} {out[-300:]} {deps} {r.calls()}")
    return problems


def a_halt_opened_between_classification_and_launch_stops_the_stack_launch(tmp):
    problems = []
    r = Rig(tmp / "halt-stack-mid")
    r.deployed(r.release)
    r.touch("halt-on-open-list", "2")
    rc, out = r.go()
    deps = deployment_states(r)
    if rc != 1 or "deploy-halt" not in out or r.calls("pilot-rollout.sh") \
            or len(deps) != 2 or deps[-1][1] != ["in_progress", "inactive"] or not r.open_issues():
        problems.append(f"a halt opened between classification and the stack launch should stop the run before the rollout and mark the stack deployment inactive: {rc} {out[-300:]} {deps} {r.calls()}")
    f = Rig(tmp / "halt-fallback-mid", page=True)
    f.deployed(f.release)
    f.touch("auto-said", "AUTO page")
    f.touch("page-release-rc", "3")
    f.touch("halt-on-open-list", "3")
    rc, out = f.go()
    pages, stacks = f.calls("page-release.sh"), f.calls("pilot-rollout.sh")
    deps = deployment_states(f)
    if rc != 1 or "deploy-halt" not in out or len(pages) != 1 or stacks \
            or len(deps) != 3 or deps[-2][1] != ["in_progress", "inactive"] or deps[-1][1] != ["in_progress", "inactive"]:
        problems.append(f"a halt opened before the stack launch after page-release.sh exited 3 should stop that launch and mark its deployment inactive: {rc} {out[-300:]} {pages} {stacks} {deps}")
    return problems


def the_runner_never_closes_a_halt(tmp):
    problems = []
    a = Rig(tmp / "never-close-success")
    a.deployed(a.release)
    a.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(a.to), label="deploy-plan")
    close_me = a.issue("deploy-halt (failed): a closed old halt [rollout auto-old]", state="closed")
    a.touch("halt-on-launch")
    rc, out = a.go({"FBX_DEPLOY_ACCEPT": f"{a.to}:{SIMPLE_STOPS}"})
    issues = a.state()["issues"]
    notice = next((i for i in issues if "deploy-plan" in i["labels"]), {})
    opened = [i for i in issues if i["number"] > close_me["number"]]
    if rc != 0 or "PASS: " not in out or notice.get("state") != "closed" or close_me["state"] != "closed" or close_me["comments"] \
            or closed_calls(a, close_me["number"]) or len(opened) != 1 or opened[0]["state"] != "open" or opened[0]["comments"] or closed_calls(a, opened[0]["number"]):
        problems.append(f"after success the runner should close only the deploy-plan notice and never close a deploy-halt issue: {rc} {out[-300:]} {issues} {a.state()['calls']}")
    d = Rig(tmp / "never-close-close-fail")
    d.deployed(d.release)
    d.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(d.to), label="deploy-plan")
    d.touch("gh-fail-issue-close")
    rc, out = d.go({"FBX_DEPLOY_ACCEPT": f"{d.to}:{SIMPLE_STOPS}"})
    deps = deployment_states(d)
    if rc != 0 or "PASS: " not in out or "could not close deploy-plan #1" not in out or deps[-1][1] != ["in_progress", "success"] \
            or len(d.calls("pilot-rollout.sh")) != 1 or d.open_issues()[0]["title"] != f"{PLAN_TITLE} abc needs a person to accept its stops":
        problems.append(f"a failed close of a deploy-plan notice should be logged and never stop a successful deploy: {rc} {out[-300:]} {deps}")
    b = Rig(tmp / "never-close-advance")
    b.deployed(b.release)
    old = b.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(b.g(b.checkout, "rev-parse", "HEAD~1")), label="deploy-plan")
    halt = b.issue("deploy-halt (plan): a halt whose body looks like a plan", state="closed", body=plan_body(b.g(b.checkout, "rev-parse", "HEAD~1")))
    b.advance()
    rc, out = b.go()
    st = {i["number"]: i for i in b.state()["issues"]}
    if rc != 0 or st[old["number"]]["state"] != "closed" or not any("superseded" in c for c in st[old["number"]]["comments"]) \
            or st[halt["number"]]["state"] != "closed" or st[halt["number"]]["comments"] or closed_calls(b, halt["number"]):
        problems.append(f"when main advances the runner should close the stale deploy-plan notice and never close a deploy-halt issue: {rc} {out[-300:]} {st}")
    c = Rig(tmp / "never-close-plan-body")
    c.deployed(c.release)
    c.issue("deploy-halt (plan): abc needs a person to accept its stops", body=plan_body(c.to))
    rc, out = c.go({"FBX_DEPLOY_ACCEPT": f"{c.to}:{SIMPLE_STOPS}"})
    issue = c.state()["issues"][0]
    if rc != 0 or "deploy-halt issue #1" not in out or issue["state"] != "open" or issue["comments"] or c.calls() \
            or len(c.state()["deployments"]) != 1 or closed_calls(c, 1):
        problems.append(f"an open deploy-halt issue whose body looks like a plan should still block and never be closed: {rc} {out[-300:]} {issue} {c.state()['calls']}")
    return problems


def an_acceptance_survives_a_wait_without_any_issue_change(tmp):
    problems = []
    r = Rig(tmp / "accept-wait")
    r.touch("auto-said", PLAN_SAID_SIMPLE)
    r.touch("auto-rc", "3")
    rc, out = r.go()
    issues = r.open_issues()
    if rc != 1 or len(issues) != 1 or issues[0]["labels"] != ["deploy-plan"] or "PLAN " + SIMPLE_STOPS not in out.splitlines():
        return [f"set-up: a PLAN answer should open one deploy-plan notice and stop: {rc} {out[-300:]} {issues}"]
    notice = dict(issues[0])
    r.touch("idle-out", "WAIT a timeshift process is running on this box\n")
    r.touch("idle-rc", "3")
    (r.fake / "auto-said").unlink()
    (r.fake / "auto-rc").unlink()
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{SIMPLE_STOPS}"})
    path = journal_path(r)
    if rc != 0 or out.splitlines()[-1:] != ["WAIT idle timeshift"] or not path.exists():
        return [f"an accepting run that has to wait should record its acceptance for main's head and exit 0: {rc} {out[-300:]} {path.exists()}"]
    if oct((r.tmp / "logs").stat().st_mode & 0o777) != "0o700" or oct(path.parent.stat().st_mode & 0o777) != "0o700" \
            or oct(path.stat().st_mode & 0o777) != "0o600" or path.stat().st_uid != os.geteuid():
        problems.append(f"the journal file should be owned by the user and mode 600 in a 700 directory under a 700 state directory: {oct(path.stat().st_mode & 0o777)} {oct(path.parent.stat().st_mode & 0o777)} {oct((r.tmp / 'logs').stat().st_mode & 0o777)} {path.stat().st_uid}")
    lines = path.read_text().splitlines()
    parts = lines[0].split(" ") if len(lines) == 1 else []
    if len(lines) != 1 or len(parts) != 3 or parts[0] != SIMPLE_STOPS or parts[1] != "4242" or not parts[2]:
        problems.append(f"the journal should hold one line of the names, the run id and the time: {path.read_text()!r}")
    after = r.state()["issues"][0]
    if after["state"] != notice["state"] or after["comments"] != notice["comments"] or after["updatedAt"] != notice["updatedAt"] or len(r.state()["issues"]) != 1:
        problems.append(f"accepting and waiting should not change any issue: {notice} {after}")
    (r.fake / "idle-out").unlink()
    (r.fake / "idle-rc").unlink()
    rc, out = r.go()
    if rc != 0 or "accepted earlier on" not in out or len(r.calls("pilot-rollout.sh")) != 1 or r.open_issues():
        problems.append(f"a later run without accept should feed the recorded names to the builder and deploy: {rc} {out[-400:]} {len(r.calls('pilot-rollout.sh'))} {[i['title'] for i in r.open_issues()]}")
    inputs = r.lines("auto-input-calls.jsonl")
    if not inputs or inputs[-1][3:] != ["--accept", SIMPLE_STOPS]:
        problems.append(f"the accepted run should pass the recorded names to auto_input.py: {inputs}")
    return problems


def a_deleted_journal_withdraws_the_acceptance_before_launch(tmp):
    problems = []
    r = Rig(tmp / "accept-deleted")
    r.deployed(r.release)
    path = write_journal(r)
    r.touch("delete-journal")
    rc, out = r.go()
    deps = deployment_states(r)
    if rc != 1 or "acceptance" not in out or path.exists() or r.calls("pilot-rollout.sh") or r.calls("page-release.sh") \
            or len(deps) != 2 or deps[-1][1] != ["in_progress", "inactive"]:
        problems.append(f"a journal file deleted after classification should stop the run before the launch and mark the deployment inactive: {rc} {out[-300:]} {path.exists()} {deps} {r.calls()}")
    return problems


def one_hundred_open_halts_stop_the_run(tmp):
    problems = []
    r = Rig(tmp / "hundred-halts")
    st = r.state()
    for k in range(100):
        st["issues"].append({"number": k + 1, "title": f"deploy-halt (failed): halt {k}", "body": "", "labels": ["deploy-halt"], "state": "open", "comments": [], "updatedAt": ISSUE_UPDATED})
    r.save(st)
    rc, out = r.go()
    calls = open_halt_list_calls(r)
    if rc != 1 or "100" not in out or r.calls() or r.posted() or r.lines("evidence-calls.jsonl") or r.lines("auto-input-calls.jsonl") \
            or r.state()["deployments"] or len(calls) != 1 or "&page=" in calls[0][1]:
        problems.append(f"a listing of 100 open deploy-halt issues should stop the run from one unpaginated request without deploying: {rc} {out[-300:]} {calls}")
    return problems


def a_plan_notice_is_opened_once_per_sha_and_closed_when_main_moves(tmp):
    problems = []
    r = Rig(tmp / "plan-notice-once")
    r.touch("auto-said", PLAN_SAID_SIMPLE)
    r.touch("auto-rc", "3")
    rc, out = r.go()
    issues = r.open_issues()
    if rc != 1 or "PLAN " + SIMPLE_STOPS not in out.splitlines() or len(issues) != 1 or issues[0]["labels"] != ["deploy-plan"]:
        return [f"a PLAN answer should open one deploy-plan notice and stop: {rc} {out[-300:]} {issues}"]
    i = issues[0]
    if not i["title"].startswith(PLAN_TITLE) or f"stops: {SIMPLE_STOPS}\n" not in i["body"] or f"commit: {r.to}" not in i["body"] \
            or f"gh workflow run deploy-pilot.yml --ref main -f accept='{r.to}:{SIMPLE_STOPS}'" not in i["body"] \
            or "tasks:sshd: the task changes on the host" not in i["body"] or "a released migration changed" not in i["body"] \
            or "reopened" in i["body"]:
        problems.append(f"the deploy-plan notice should quote the names line, each explanation and the one command that clears them: {i}")
    rc, out = r.go()
    if rc != 1 or len(r.open_issues()) != 1 or len([c for c in r.state()["calls"] if c[:2] == ["issue", "create"]]) != 1:
        problems.append(f"a second PLAN run for the same head should open no second notice: {rc} {[i['title'] for i in r.open_issues()]} {r.state()['calls']}")
    old = r.to
    r.advance()
    rc, out = r.go()
    st = r.state()
    old_issue = st["issues"][0]
    opened = [x for x in st["issues"] if x["state"] == "open"]
    if rc != 1 or old_issue["state"] != "closed" or not any("superseded" in c and r.to in c for c in old_issue["comments"]) \
            or len(opened) != 1 or opened[0]["number"] == 1 or f"commit: {r.to}" not in opened[0]["body"] \
            or f"stops: {SIMPLE_STOPS}\n" not in opened[0]["body"] or opened[0]["labels"] != ["deploy-plan"] \
            or r.to[:12] not in opened[0]["title"] or f"-f accept='{r.to}:{SIMPLE_STOPS}'" not in opened[0]["body"]:
        problems.append(f"when main moves the old deploy-plan notice should be closed as superseded and a fresh one opened for the new head: {rc} {out[-300:]} {st['issues']}")
    f = Rig(tmp / "plan-notice-close-fail")
    f.touch("auto-said", PLAN_SAID_SIMPLE)
    f.touch("auto-rc", "3")
    f.go()
    f.advance()
    f.touch("gh-fail-issue-close")
    rc, out = f.go()
    if rc != 1 or "could not close deploy-plan #1" not in out or len(f.open_issues()) != 2:
        problems.append(f"a failed close of a stale deploy-plan notice should be logged and still open the new notice: {rc} {out[-300:]} {[i['title'] for i in f.open_issues()]}")
    a = Rig(tmp / "plan-notice-does-not-block")
    a.deployed(a.release)
    a.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(a.to), label="deploy-plan")
    rc, out = a.go()
    if rc != 0 or len(a.calls("pilot-rollout.sh")) != 1 or a.open_issues() or not any(c[:3] == ["issue", "close", "1"] for c in a.state()["calls"]):
        problems.append(f"an open deploy-plan notice should not block a safe change and should close after it deploys: {rc} {out[-300:]} {a.state()['calls']}")
    return problems


def a_closed_halt_for_a_failed_rollout_is_still_found(tmp):
    problems = []
    rid = "auto-20261225-010203-abcdef12"
    r = Rig(tmp / "closed-halt-rollout")
    r.deployed(r.release)
    r.deployed(r.to, states=("in_progress", "failure"), rollout=rid)
    r.issue(f"deploy-halt (failed): stack rollout exited 1 at W8 [rollout {rid}]", state="closed")
    rc, out = r.go()
    calls = [c for c in r.state()["calls"] if c[:1] == ["api"]]
    opened = [c for c in calls if "labels=deploy-halt&state=open" in c[1]]
    closed = [c for c in calls if "labels=deploy-halt&state=closed" in c[1] and "&page=" in c[1]]
    deps = deployment_states(r)
    if rc != 0 or "closed deploy-halt #1" not in out or len(r.calls("pilot-rollout.sh")) != 1 or not opened or any("&page=" in c[1] for c in opened) \
            or not closed or not deps or deps[-1][1] != ["in_progress", "success"] or r.state()["issues"][0]["state"] != "closed":
        problems.append(f"failure recovery should still look up a closed deploy-halt issue for a failed rollout id: {rc} {out[-300:]} {opened} {closed} {deps}")
    return problems


def journal_files_pruned_and_malformed(tmp):
    problems = []
    r = Rig(tmp / "journal-pruned")
    r.deployed(r.release)
    victim = write_journal(r, sha="a" * 40, names="other-stop", when="2026-12-26T00:00:00Z")
    rc, out = r.go()
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or victim.exists() or accepted_files(r) != []:
        problems.append(f"a journal file for another commit should be removed at the start of a run: {rc} {out[-300:]} {victim.exists()} {accepted_files(r)}")
    m = Rig(tmp / "journal-malformed")
    m.touch("auto-said", PLAN_SAID_SIMPLE)
    m.touch("auto-rc", "3")
    f = write_journal(m, names="bad*stop")
    rc, out = m.go()
    inputs = m.lines("auto-input-calls.jsonl")
    if rc != 1 or f.exists() or not inputs or "--accept" in inputs[-1][3:] or m.calls() or m.posted() or m.state()["deployments"] \
            or len(m.open_issues()) != 1 or m.open_issues()[0]["labels"] != ["deploy-plan"]:
        problems.append(f"a malformed journal file should be removed and the builder asked without an acceptance, then a PLAN stop opens a notice without deploying: {rc} {out[-300:]} {f.exists()} {inputs}")
    if os.geteuid() != 0:
        u = Rig(tmp / "journal-unreadable")
        u.touch("auto-said", PLAN_SAID_SIMPLE)
        u.touch("auto-rc", "3")
        f = write_journal(u)
        f.chmod(0o000)
        rc, out = u.go()
        inputs = u.lines("auto-input-calls.jsonl")
        if rc != 1 or f.exists() or not inputs or "--accept" in inputs[-1][3:] or u.calls() or u.posted() or u.state()["deployments"] or len(u.open_issues()) != 1:
            problems.append(f"an unreadable journal file should be removed and the builder asked without an acceptance: {rc} {out[-300:]} {f.exists()} {inputs}")
    return problems


def accepted_comment_does_not_revoke(tmp):
    problems = []
    r = Rig(tmp / "accepted-comment")
    r.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(r.to), label="deploy-plan")
    r.touch("evidence", "no")
    r.run("ci.yml", r.to, status="in_progress", conclusion=None)
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{SIMPLE_STOPS}"})
    path = journal_path(r)
    if rc != 0 or "WAIT CI run 8000 on" not in out or not path.exists():
        return [f"set-up: accepting run that waits for CI should write the journal file: {rc} {out[-300:]} {path.exists()}"]
    st = r.state()
    st["issues"][0]["comments"].append("a comment while CI is pending")
    st["issues"][0]["updatedAt"] = "2026-12-25T02:30:00Z"
    st["runs"][0].update({"status": "completed", "conclusion": "success"})
    r.save(st)
    r.touch("evidence", "yes")
    rc, out = r.go()
    if rc != 0 or "accepted earlier on" not in out or len(r.calls("pilot-rollout.sh")) != 1 or r.open_issues():
        problems.append(f"a comment added while CI was pending should leave the acceptance in force and deploy: {rc} {out[-400:]} {len(r.calls('pilot-rollout.sh'))} {[i['title'] for i in r.open_issues()]}")
    return problems


def accepted_modes_at_read(tmp):
    problems = []
    def setup(name):
        r = Rig(tmp / name)
        r.touch("idle-out", "WAIT a timeshift process is running on this box\n")
        r.touch("idle-rc", "3")
        rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{SIMPLE_STOPS}"})
        path = journal_path(r)
        if rc != 0 or not path.exists():
            return r, path, f"set-up: accepting run that waits should write the journal file: {rc} {out[-300:]} {path.exists()}"
        (r.fake / "idle-out").unlink()
        (r.fake / "idle-rc").unlink()
        return r, path, None
    r, path, err = setup("accepted-read-good")
    if err:
        return [err]
    if path.stat().st_uid != os.geteuid() or oct(path.stat().st_mode & 0o777) != "0o600":
        problems.append(f"the journal file should be owned by the user and mode 600: {path.stat().st_uid} {oct(path.stat().st_mode & 0o777)}")
    rc, out = r.go()
    if rc != 0 or "accepted earlier on" not in out or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"a journal file owned by the user with mode 600 in 700 directories should be accepted and deploy: {rc} {out[-300:]}")
    for name, mark, what in (("state-dir", "state", "state directory"), ("accepted-dir", "accepted", "accepted-stops directory"), ("file", "file", "accepted file")):
        b, bp, err = setup(f"accepted-read-{name}")
        if err:
            problems.append(err)
            continue
        if mark == "state":
            (b.tmp / "logs").chmod(0o775)
        elif mark == "accepted":
            (b.tmp / "logs" / "accepted").chmod(0o775)
        else:
            bp.chmod(0o660)
        calls0, deps0 = len(b.calls()), len(b.state()["deployments"])
        rc, out = b.go()
        if rc != 1 or "writable by group or others" not in out or len(b.calls()) != calls0 or len(b.state()["deployments"]) != deps0 or b.open_issues() or "accepted earlier on" in out:
            problems.append(f"a group-writable {what} at read time should stop the run 1 with a clear reason and deploy nothing: {rc} {out[-300:]} {b.calls()[calls0:]}")
        mode = ((b.tmp / "logs") if mark == "state" else (b.tmp / "logs" / "accepted") if mark == "accepted" else bp).stat().st_mode & 0o777
        want = 0o660 if mark == "file" else 0o775
        if mode != want or not bp.exists():
            problems.append(f"the read path should not change modes or remove the file for an unsafe {what}: {oct(mode)} {bp.exists()}")
    if os.geteuid() == 0:
        o, op, err = setup("accepted-read-owner")
        if err:
            problems.append(err)
        else:
            os.chown(op, 1, 1)
            calls0, deps0 = len(o.calls()), len(o.state()["deployments"])
            rc, out = o.go()
            if rc != 1 or "not owned by the user" not in out or len(o.calls()) != calls0 or len(o.state()["deployments"]) != deps0:
                problems.append(f"an accepted file owned by another user at read time should stop the run and deploy nothing: {rc} {out[-300:]}")
    return problems


def accepted_stops_with_path(tmp):
    problems = []
    stops = "stack-unit,edited-migration:crates/fbx-io/migrations/V1__journal.sql"
    r = Rig(tmp / "accepted-path")
    r.touch("idle-out", "WAIT a timeshift process is running on this box\n")
    r.touch("idle-rc", "3")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{stops}"})
    path = journal_path(r)
    if rc != 0 or "WAIT idle timeshift" not in out.splitlines() or not path.exists():
        return [f"set-up: accepting run with a stop path that waits should write the journal file: {rc} {out[-300:]} {path.exists()}"]
    (r.fake / "idle-out").unlink()
    (r.fake / "idle-rc").unlink()
    rc, out = r.go()
    inputs = r.lines("auto-input-calls.jsonl")
    if rc != 0 or "accepted earlier on" not in out or len(r.calls("pilot-rollout.sh")) != 1 or r.open_issues() or not inputs or inputs[-1][3:] != ["--accept", stops]:
        problems.append(f"a recorded stop name containing '/' should survive a wait and deploy: {rc} {out[-400:]} {len(r.calls('pilot-rollout.sh'))} {inputs}")
    return problems


def accepted_existing_directories(tmp):
    problems = []
    r = Rig(tmp / "accepted-modes")
    state = r.tmp / "logs"
    accepted = state / "accepted"
    accepted.mkdir(parents=True)
    state.chmod(0o755)
    accepted.chmod(0o755)
    r.touch("idle-out", "WAIT a timeshift process is running on this box\n")
    r.touch("idle-rc", "3")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{SIMPLE_STOPS}"})
    path = accepted / r.to
    if rc != 0 or "WAIT idle timeshift" not in out.splitlines() or not path.exists():
        return [f"set-up: accepting run with existing directories should write the journal file: {rc} {out[-300:]} {path.exists()}"]
    if oct(state.stat().st_mode & 0o777) != "0o700" or oct(accepted.stat().st_mode & 0o777) != "0o700" or oct(path.stat().st_mode & 0o777) != "0o600":
        problems.append(f"existing state and accepted directories should be secured to 700 and the file to 600: {oct(state.stat().st_mode & 0o777)} {oct(accepted.stat().st_mode & 0o777)} {oct(path.stat().st_mode & 0o777)}")
    return problems


def accepted_failed_deploy_keeps(tmp):
    problems = []
    r = Rig(tmp / "accepted-failed")
    r.deployed(r.release)
    r.touch("pilot-rollout-rc", "1")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{SIMPLE_STOPS}"})
    path = journal_path(r)
    issues = r.open_issues()
    if rc != 1 or not path.exists() or len(issues) != 1 or not any(i["title"].startswith("deploy-halt (failed)") for i in issues):
        return [f"a failed accepted deploy should keep the journal file and open its failure halt: {rc} {path.exists()} {[i['title'] for i in issues]} {out[-400:]}"]
    st = r.state()
    for i in st["issues"]:
        if i["title"].startswith("deploy-halt (failed)"):
            i["state"] = "closed"
    r.save(st)
    (r.fake / "pilot-rollout-rc").unlink()
    calls0 = len(r.calls("pilot-rollout.sh"))
    rc, out = r.go()
    if rc != 0 or "accepted earlier on" not in out or len(r.calls("pilot-rollout.sh")) != calls0 + 1 or r.open_issues():
        problems.append(f"after the failure halt is closed the next run should deploy the same head and stops without accept: {rc} {out[-400:]} {len(r.calls('pilot-rollout.sh'))} {[i['title'] for i in r.open_issues()]}")
    return problems


def accepted_write_failure(tmp):
    problems = []
    r = Rig(tmp / "accepted-crash")
    state = r.tmp / "logs"
    accepted = state / "accepted"
    accepted.mkdir(parents=True)
    state.chmod(0o700)
    accepted.chmod(0o700)
    (accepted / r.to).mkdir()
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{SIMPLE_STOPS}"})
    leftovers = sorted(p.name for p in accepted.iterdir())
    inside = sorted(p.name for p in (accepted / r.to).iterdir())
    if rc != 1 or "could not store the acceptance for" not in out or r.calls() or r.posted() or r.state()["deployments"] or r.open_issues() or leftovers != [r.to] or inside:
        problems.append(f"a failed rename of the journal file should stop the run 1 with a clear reason and deploy nothing: {rc} {out[-300:]} {r.calls()} {leftovers} {inside}")
    return problems


def accepted_prune_checks_the_directory(tmp):
    problems = []
    for name, state_mode, want in (("perm", 0o775, "writable by group or others"), ("symlink", 0o700, "is not a directory")):
        r = Rig(tmp / f"accepted-prune-{name}")
        state = r.tmp / "logs"
        state.mkdir(parents=True)
        state.chmod(state_mode)
        target = r.tmp / "accepted-target"
        target.mkdir()
        target.chmod(0o700)
        victim = target / "42"
        victim.write_text("recovery state\n")
        victim.chmod(0o600)
        (state / "accepted").symlink_to(target)
        deps0 = len(r.state()["deployments"])
        rc, out = r.go()
        if rc != 1 or want not in out or not victim.exists() or r.calls() or len(r.state()["deployments"]) != deps0 or r.open_issues():
            problems.append(f"a {name} accepted directory ({oct(state_mode)}) should stop the run 1 before pruning anything, naming '{want}': {rc} {out[-300:]} victim={victim.exists()} {r.calls()}")
    p = Rig(tmp / "accepted-prune-old")
    p.deployed(p.release)
    d = p.tmp / "logs" / "accepted"
    d.mkdir(parents=True)
    (p.tmp / "logs").chmod(0o700)
    d.chmod(0o700)
    old_sha, victim = d / ("a" * 40), d / "42"
    for f in (old_sha, victim):
        f.write_text("recovery state\n")
        f.chmod(0o600)
    rc, out = p.go()
    if rc != 0 or old_sha.exists() or victim.exists() or len(p.calls("pilot-rollout.sh")) != 1:
        problems.append(f"a safe accepted directory should lose the stale files and deploy: {rc} {out[-300:]} {old_sha.exists()} {victim.exists()}")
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
        if not i["title"].startswith(PLAN_TITLE) or i["labels"] != ["deploy-plan"] or f"stops: {PLAN_NAMES}\n" not in i["body"] \
                or f"commit: {r.to}" not in i["body"] \
                or f"gh workflow run deploy-pilot.yml --ref main -f accept='{r.to}:{PLAN_NAMES}'" not in i["body"] \
                or "stack-unit: the task 'The stack's unit' changes on the host" not in i["body"] or "a released migration never changes" not in i["body"] \
                or "reopened" in i["body"] or not r.state().get("labels", {}).get("deploy-plan"):
            problems.append(f"the deploy-plan notice should quote the names line, each explanation and the one command that clears them, and the label should be created: {i}")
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
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{','.join(names.split(',')[:-1])}"})
    problems = []
    if rc != 1 or r.calls() or len(r.open_issues()) != 1:
        problems.append(f"a dispatch whose accept lacks one stop name should refuse: {rc} {out[-300:]}")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{names}"})
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 1 or calls[0]["argv"][2] != r.to or r.open_issues():
        return problems + [f"a dispatch with exactly the halt's stop names should deploy and close the halt: {rc} {[c['argv'] for c in calls]} {out[-600:]}"]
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
    if set(inputs) != {"accept"} or inputs["accept"].get("type") != "string" or inputs["accept"].get("default") != "" \
            or "<sha40>:<names>" not in str(inputs["accept"].get("description", "")):
        problems.append(f"a dispatch should take one string input, accept as <sha40>:<names>, empty by default: {inputs}")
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


def acceptance_is_bound_to_one_commit(tmp):
    problems = []
    r = Rig(tmp / "accept-stale")
    r.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(r.to), label="deploy-plan")
    a = r.to
    path = write_journal(r)
    b = r.advance()
    r.touch("auto-said", PLAN_SAID_SIMPLE)
    r.touch("auto-rc", "3")
    rc, out = r.go()
    issues = r.state()["issues"]
    old = issues[0] if issues else {}
    opened = r.open_issues()
    if rc != 1 or path.exists() or r.calls() or r.state()["deployments"]:
        problems.append(f"an acceptance for {a[:12]} must not deploy or survive when main's head moves to {b[:12]}: {rc} {path.exists()} {r.calls()} {out[-400:]}")
    if old.get("state") != "closed" or not any("superseded" in c and b in c for c in old.get("comments", [])):
        problems.append(f"main moving to {b[:12]} should close the old deploy-plan notice as superseded by the new head: {old}")
    if len(opened) != 1 or opened[0]["number"] == 1 or f"commit: {b}" not in opened[0]["body"] or b[:12] not in opened[0]["title"] \
            or f"stops: {SIMPLE_STOPS}\n" not in opened[0]["body"] or f"-f accept='{b}:{SIMPLE_STOPS}'" not in opened[0]["body"] \
            or opened[0]["labels"] != ["deploy-plan"]:
        problems.append(f"the new head {b[:12]} should open a fresh deploy-plan notice even with the same stops, naming its commit and dispatch line: {opened} {out[-400:]}")
    heads = r.lines("auto-input-heads.jsonl")
    if not heads or heads[-1] != b:
        problems.append(f"the classifier should run from the checkout at the new head {b[:12]}: {heads}")
    return problems


def accept_names_one_commit(tmp):
    problems = []
    r = Rig(tmp / "accept-form")
    r.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(r.to), label="deploy-plan")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": SIMPLE_STOPS})
    line = f"gh workflow run deploy-pilot.yml --ref main -f accept='{r.to}:{SIMPLE_STOPS}'"
    if rc != 1 or line not in out or r.calls() or r.posted() or r.state()["deployments"] or journal_path(r).exists():
        problems.append(f"the old names-only accept form should be refused and print the exact new line: {rc} {line!r} {out[-400:]}")
    other = r.g(r.checkout, "rev-parse", "HEAD~1")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{other}:{SIMPLE_STOPS}"})
    if rc != 1 or "not main's head" not in out or r.calls() or r.posted() or r.state()["deployments"] or journal_path(r).exists():
        problems.append(f"a dispatch whose commit is not main's head should be refused: {rc} {out[-400:]}")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:{SIMPLE_STOPS}"})
    heads = r.lines("auto-input-heads.jsonl")
    inputs = r.lines("auto-input-calls.jsonl")
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or r.open_issues() or not inputs or inputs[-1][3:] != ["--accept", SIMPLE_STOPS] \
            or not heads or heads[-1] != r.to or not journal_path(r).exists():
        problems.append(f"a dispatch as <sha40>:<names> for main's head should deploy from the pinned checkout with a journal file: {rc} {out[-400:]} {inputs} {heads}")
    z = Rig(tmp / "accept-no-notice")
    rc, out = z.go({"FBX_DEPLOY_ACCEPT": f"{z.to}:{SIMPLE_STOPS}"})
    if rc != 0 or len(z.calls("pilot-rollout.sh")) != 1 or z.open_issues() or not journal_path(z).exists() \
            or any(c[:2] == ["issue", "close"] for c in z.state()["calls"]):
        problems.append(f"a valid accept should deploy without a plan notice and close no issue as part of accepting: {rc} {out[-400:]} {z.state()['calls']}")
    return problems


def one_revision_per_run(tmp):
    problems = []
    r = Rig(tmp / "head-moves")
    parent = r.g(r.checkout, "rev-parse", "HEAD~1")
    r.touch("move-head", parent + "\n")
    rc, out = r.go()
    inputs = r.lines("auto-input-calls.jsonl")
    if rc != 1 or inputs or r.calls() or r.state()["deployments"] or r.lines("evidence-calls.jsonl") \
            or "the checkout moved to" not in out or parent not in out:
        problems.append(f"a checkout that moves after main's head is resolved should stop the run before the classifier runs: {rc} {inputs} {out[-400:]}")
    return problems


def accept_does_not_echo_untrusted_input(tmp):
    problems = []
    token = "ghp_S3cr3tToken0123456789abcdefABCDEF"
    r = Rig(tmp / "accept-echo-old")
    r.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(r.to), label="deploy-plan")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": token})
    if rc != 1 or token in out or "accept must name the commit and its stops as <sha40>:<names>" not in out \
            or r.calls() or r.state()["deployments"] or journal_path(r).exists():
        problems.append(f"an old names-only accept holding a token must be refused without echoing it: {rc} {out[-400:]}")
    c = Rig(tmp / "accept-echo-colon")
    c.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(c.to), label="deploy-plan")
    rc, out = c.go({"FBX_DEPLOY_ACCEPT": token + ":with-colon"})
    if rc != 1 or token in out or c.calls() or c.state()["deployments"] or journal_path(c).exists():
        problems.append(f"an old names-only accept holding a token and a colon must be refused without echoing it: {rc} {out[-400:]}")
    w = Rig(tmp / "accept-echo-wrong")
    w.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=plan_body(w.to), label="deploy-plan")
    other = w.g(w.checkout, "rev-parse", "HEAD~1")
    rc, out = w.go({"FBX_DEPLOY_ACCEPT": f"{other}:{token}"})
    if rc != 1 or token in out or "not main's head" not in out or w.calls() or w.state()["deployments"] or journal_path(w).exists():
        problems.append(f"a dispatch for another commit must not echo a token in its accept value: {rc} {out[-400:]}")
    return problems


def running_script_is_not_replaced(tmp):
    problems = []
    r = Rig(tmp / "self-replace")
    r.touch("replace-script")
    rc, out = r.go()
    states = [d[1] for d in deployment_states(r)]
    if rc != 0 or "PASS: " not in out or (r.fake / "replaced").exists() or len(r.calls("pilot-rollout.sh")) != 1 \
            or states[-1:] != [["in_progress", "success"]]:
        problems.append(f"a checkout that replaces auto-deploy.sh while it runs must not change the commands the run executes: {rc} {out[-400:]} replaced={(r.fake / 'replaced').exists()} {states}")
    return problems


def a_never_acceptable_stop_is_not_journaled(tmp):
    problems = []
    r = Rig(tmp / "accept-absolute")
    r.deployed(r.release)
    r.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=f"stops: wipe\ncommit: {r.to}\nreason: plan\n", label="deploy-plan")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": f"{r.to}:wipe"})
    path = journal_path(r)
    inputs = r.lines("auto-input-calls.jsonl")
    if rc != 1 or path.exists() or "the accepted stops do not clear" not in out or r.calls("pilot-rollout.sh") \
            or len(r.state()["deployments"]) != 1 or not inputs or inputs[-1][3:] != ["--accept", "wipe"] \
            or len(r.open_issues()) != 1 or r.open_issues()[0]["labels"] != ["deploy-plan"]:
        problems.append(f"an accept for an absolute stop should be refused by the classifier before any journal file is written: {rc} {out[-400:]} {path.exists()} {inputs}")
    p = Rig(tmp / "accept-absolute-replay")
    p.deployed(p.release)
    p.issue(f"{PLAN_TITLE} abc needs a person to accept its stops", body=f"stops: wipe\ncommit: {p.to}\nreason: plan\n", label="deploy-plan")
    f = write_journal(p, names="wipe")
    rc, out = p.go()
    if rc != 1 or f.exists() or "the accepted stops do not clear" not in out or p.calls("pilot-rollout.sh") or len(p.state()["deployments"]) != 1 \
            or len(p.open_issues()) != 1:
        problems.append(f"a recorded acceptance the classifier refuses should be removed without deploying: {rc} {out[-400:]} {f.exists()}")
    p.touch("auto-said", "PLAN wipe\nwipe: an absolute stop\n")
    p.touch("auto-rc", "3")
    rc, out = p.go()
    inputs = p.lines("auto-input-calls.jsonl")
    if rc != 1 or "PLAN wipe" not in out.splitlines() or f.exists() or p.calls("pilot-rollout.sh") or len(p.state()["deployments"]) != 1 \
            or len(p.open_issues()) != 1 or not inputs or "--accept" in inputs[-1][3:]:
        problems.append(f"after the refused journal file is removed the next run should stop on the PLAN answer without an acceptance or deploy: {rc} {out[-400:]} {inputs}")
    return problems


CASES = (halt_in_force, an_open_halt_blocks_even_with_a_valid_acceptance,
         a_halt_opened_between_classification_and_launch_stops_the_page_launch,
         a_halt_opened_between_classification_and_launch_stops_the_stack_launch,
         the_runner_never_closes_a_halt, an_acceptance_survives_a_wait_without_any_issue_change,
         a_deleted_journal_withdraws_the_acceptance_before_launch, one_hundred_open_halts_stop_the_run,
         a_plan_notice_is_opened_once_per_sha_and_closed_when_main_moves,
         a_closed_halt_for_a_failed_rollout_is_still_found,
         journal_files_pruned_and_malformed, accepted_comment_does_not_revoke, accepted_modes_at_read,
         accepted_stops_with_path, accepted_existing_directories, accepted_failed_deploy_keeps,
         accepted_write_failure, accepted_prune_checks_the_directory,
         acceptance_is_bound_to_one_commit, accept_names_one_commit, one_revision_per_run,
         accept_does_not_echo_untrusted_input, running_script_is_not_replaced,
         a_never_acceptable_stop_is_not_journaled,
         nothing_to_deploy, release_from_every_page, not_an_ancestor, snapshots_needed, evidence_pending_or_failed, plan_needed, stack_success,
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
    print(f"PASS: deploy/aws/auto-deploy.sh stops quietly on an open deploy-halt issue, blocks with a dispatch acceptance too, and never closes, edits or relabels a halt; "
          f"opens a deploy-plan notice once per head, never reads a notice to decide anything, closes stale or deployed notices and logs close failures without stopping; "
          f"halts on a newest deployment left failed, errored or in progress with no closed halt issue for its rollout, and goes on once a person closed it; finds the stack release across pages and never falls back once deployments exist; "
          f"refuses a release main never held; prints WAIT for pending evidence, a running or newly started snapshot run and a busy box, and ends 1 with no halt on failed evidence or a failed snapshot run, never starting one twice; "
          f"journals an accepted dispatch by main's head as names, run id and time in the accepted directory, feeds a later run's names to the builder and requires AUTO again, prunes other heads and refuses never-acceptable stops; "
          f"re-checks main's head, a needed journal file and the open-halt listing before each launch, marking an already recorded deployment inactive; "
          f"deploys the stack or the page from a clean checkout, records each deployment in progress, then success or failure; "
          f"keeps the full log on the runner and only scrubbed step lines in the Actions log; a failure, a breach or a log that could not be written opens a halt with the rollout id, the step, a reason code, the run link and the log path and nothing more; "
          f"deploy-pilot.yml runs only for main; it binds an acceptance to one commit, refuses names-only and other-commit accepts and never echoes untrusted accept input, runs from a script copy outside the checkout, pins the checkout before classification and stops if it moves, checks the acceptance path ownership and modes before pruning or reading, and deploys a docs-only merge with the real auto_input.py and needs-snapshots ({len(CASES)} case families)")


if __name__ == "__main__":
    main()
