import calendar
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
TOOLS = ["awk", "bash", "chmod", "cp", "cut", "date", "dirname", "env", "git", "grep", "head", "mkdir", "mktemp", "paste", "python3", "rm", "sed", "tail", "tee", "tr"]
IDENT = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid",
         "GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": "gc.auto", "GIT_CONFIG_VALUE_0": "0", "GIT_CONFIG_KEY_1": "maintenance.auto", "GIT_CONFIG_VALUE_1": "false"}

FAKE_GH = """#!{python} -I
import json, os, re, subprocess, sys, time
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
def flags(rest, allowed, most, switches=()):
    pos, opts, i = [], {{}}, 0
    while i < len(rest):
        a = rest[i]
        if a.startswith("-"):
            if a in switches:
                opts[a] = True
                i += 1
                continue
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
    if state not in ("open", "closed", "all") or not o.get("json") or not set(fields) <= {{"number", "title", "body", "labels", "state"}}:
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
    labels = [o["label"]] if "label" in o else []
    for label in labels:
        if label not in st.setdefault("labels", []):
            die(f"could not add label: '{{label}}' not found")
    n = len(st["issues"]) + 1
    st["issues"].append({{"number": n, "title": o["title"], "body": open(o["body"]).read(), "labels": labels, "state": "open", "comments": []}})
    save()
    print(f"https://github.com/owner/repo/issues/{{n}}")
elif args[:2] == ["label", "create"]:
    if os.path.exists(os.path.join(os.environ["FAKE"], "gh-fail-label-create")):
        die("HTTP 502: Server Error")
    pos, o = flags(args[2:], {{"--color": "color", "--description": "description"}}, 1, {{"--force"}})
    if len(pos) != 1:
        die("fake gh: label create takes one name")
    labels = st.setdefault("labels", [])
    if pos[0] in labels and not o.get("--force"):
        die(f"label with name '{{pos[0]}}' already exists; use `--force` to update its color and description")
    if pos[0] not in labels:
        labels.append(pos[0])
    save()
elif args[:2] == ["issue", "edit"]:
    pos, o = flags(args[2:], {{"--body-file": "body", "-F": "body"}}, 1)
    found = [i for i in st["issues"] if pos and str(i["number"]) == pos[0]]
    if not found:
        die("could not resolve to an issue")
    if "body" not in o:
        die("fake gh: issue edit takes --body-file")
    found[0]["body"] = open(o["body"]).read()
    found[0].setdefault("edits", 0)
    found[0]["edits"] += 1
    save()
elif args[:2] == ["issue", "close"]:
    pos, o = flags(args[2:], {{"--comment": "comment", "-c": "comment", "--reason": "reason", "-r": "reason"}}, 1)
    found = [i for i in st["issues"] if pos and str(i["number"]) == pos[0]]
    if not found:
        die("could not resolve to an issue")
    found[0]["state"] = "closed"
    if "comment" in o:
        found[0]["comments"].append(o["comment"])
    save()
elif args[:2] == ["workflow", "run"]:
    pos, o = flags(args[2:], {{"--ref": "ref", "-r": "ref"}}, 1)
    if pos != ["upgrade-snapshots.yml"]:
        die(f"could not find any workflows named {{pos}}")
    st["dispatches"].append({{"workflow": pos[0], "ref": o.get("ref")}})
    if os.path.exists(os.path.join(os.environ["FAKE"], "gh-unlisted")):
        save()
        sys.exit(0)
    st["runs"].append({{"id": 7000 + len(st["runs"]), "workflow": pos[0], "head_sha": st["main"], "status": "queued", "conclusion": None, "event": "workflow_dispatch", **{{k: time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()) for k in ("created_at", "updated_at")}}}})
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
    if method == "GET" and parts == ["deployments"] and set(q) == {{"environment", "per_page", "page"}} and q["environment"] == "pilot" and q["per_page"] == "100":
        n = int(q["page"])
        save()
        print(json.dumps([{{k: v for k, v in d.items() if k != "statuses"}} for d in list(reversed(st["deployments"]))[(n - 1) * 100 : n * 100]]))
    elif method == "GET" and len(parts) == 3 and parts[0] == "deployments" and parts[2] == "statuses" and q == {{"per_page": "100"}}:
        d = deployment(int(parts[1]))
        save()
        print(json.dumps(list(reversed(d["statuses"]))))
    elif method == "POST" and parts == ["deployments"] and not q:
        if not re.fullmatch(r"[0-9a-f]{{40}}", str(body.get("ref"))) or body.get("environment") != "pilot" or body.get("required_contexts") != [] or body.get("auto_merge") is not False or len(body.get("description") or "") > 140:
            die(f"HTTP 422: the deployment is not for one commit in pilot with no required contexts and no auto merge and a description of at most 140 characters: {{body}}")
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
        body["created_at"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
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
        "release": os.environ.get("FBX_PILOT_RELEASE"), "profile": os.environ.get("AWS_PROFILE"), "agent": "SSH_AUTH_SOCK" in os.environ,
        "front_release": os.environ.get("FBX_PILOT_FRONT_RELEASE")}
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
if tool == "pilot-rollout.sh" and args[1:] == ["close"]:
    seen["tool"] = "pilot-rollout.sh close"
    with open(fake / "calls.jsonl", "a") as f:
        f.write(json.dumps(seen) + "\\n")
    if (fake / "close-drops").exists():
        record = Path(os.environ["FBX_PILOT_CONFIG"]) / f"pilot-rollout-{args[0]}.jsonl"
        with open(record, "a") as f:
            f.write(json.dumps({"rollout": args[0], "step": "all", "event": "live-closed"}, separators=(",", ":")) + "\\n")
    sys.exit(int((fake / "close-rc").read_text()) if (fake / "close-rc").exists() else 0)
if tool == "pilot-rollout.sh" and args[1:] in (["late"], ["late", "now"]):
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", args[0]):
        sys.exit("the rollout id is lower-case letters, digits and dashes, at most 40")
    seen["tool"] = " ".join(["pilot-rollout.sh", *args[1:]])
    late = "-".join(args[1:])
    with open(fake / "calls.jsonl", "a") as f:
        f.write(json.dumps(seen) + "\\n")
    real = fake / "real-late.json"
    if real.exists():
        j = json.loads(real.read_text())
        sys.exit(subprocess.run(["bash", j["script"], "r", "late"], env=j["env"], cwd=j["root"], check=False).returncode)
    print((fake / f"{late}-err").read_text() if (fake / f"{late}-err").exists() else "", end="", file=sys.stderr)
    said = fake / f"{late}-out"
    print(said.read_text() if said.exists() else "LATE ok: no restart and no failed snapshot", flush=True)
    sys.exit(int((fake / f"{late}-rc").read_text()) if (fake / f"{late}-rc").exists() else 0)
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
merge = fake / "merge-during-rollout.json"
if name == "pilot-rollout" and merge.exists():
    j = json.loads(merge.read_text())
    subprocess.run(["git", "-C", j["seed"], "push", "-q", "origin", "HEAD:refs/heads/main"], check=True)
    st = json.loads((fake / "gh.json").read_text())
    st["runs"].append(j["run"])
    st["jobs"][str(j["run"]["id"])] = j["jobs"]
    (fake / "gh.json").write_text(json.dumps(st))
    r = subprocess.run(["bash", str(root / "check" / "ci_release_evidence.sh"), args[2]], capture_output=True, text=True, cwd=root)
    print(f"{'PASS' if r.returncode == 0 else 'FAIL'} W8: the evidence said {r.stdout}{r.stderr}", flush=True)
    sys.exit(r.returncode)
real = fake / "real-rollout.json"
if name == "pilot-rollout" and real.exists():
    j = json.loads(real.read_text())
    sys.exit(subprocess.run(["bash", j["script"], args[0], "all", j["commit"], j["input"], *args[4:]], env=j["env"], cwd=j["root"], check=False).returncode)
if name == "pilot-rollout" and (fake / "rollout-journal").exists():
    record = Path(os.environ["FBX_PILOT_CONFIG"]) / f"pilot-rollout-{args[0]}.jsonl"
    record.write_text("".join(json.dumps({"rollout": args[0], **row}, separators=(",", ":")) + "\\n"
                              for row in json.loads((fake / "rollout-journal").read_text())))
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
FRESH_S = 36 * 3600
if __name__ == "__main__":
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
        (fake / "gate-release").write_text(os.environ.get("FBX_PILOT_RELEASE", "none"))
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
    if rest[0] in ("--page-live", "--registry"):
        rest = rest[1:]
    else:
        ok = False
if not ok:
    print("usage: auto_input.py <from-commit> <to-commit> <out-file> [--page-live]", file=sys.stderr)
    sys.exit(2)
Path(args[2]).write_text(json.dumps({"from": args[0], "expected_changed_tasks": [], "expected_migrations": {"journal": [], "identity": []},
                                     "expected_new_settings": [], "expected_changed_files": [], "new_routes": []}))
said = fake / "auto-said"
print(said.read_text().strip() if said.exists() else "AUTO stack")
sys.exit(int((fake / "auto-rc").read_text()) if (fake / "auto-rc").exists() else 0)
"""

WRAPPER = '#!/usr/bin/env bash\nexec python3 -I "$(dirname "$0")/standin.py" {name} "$@"\n'


def stamp(ago=0):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - ago))


class Rig:
    def __init__(self, tmp, page=False, real=False, real_change=None):
        self.tmp = tmp
        self.fake = tmp / "fake"
        self.bin = tmp / "bin"
        for d in (self.fake, self.bin, tmp / "config", tmp / "runner", tmp / "home"):
            d.mkdir(parents=True)
        (self.bin / "gh").write_text(FAKE_GH.format(python=sys.executable))
        (self.bin / "gh").chmod(0o755)
        (self.bin / "aws").write_text('#!/usr/bin/env bash\n[[ "$*" = "ecr describe-images --region us-east-1 "* ]] || exit 1\nprintf "sha256:%064d\\n" 0\n')
        (self.bin / "aws").chmod(0o755)
        self.origin = tmp / "origin.git"
        self.seed = tmp / "seed"
        if real:
            subprocess.run(["git", "clone", "-q", "--bare", "--no-local", str(ROOT), str(self.origin)], check=True, env={**os.environ, **IDENT})
            self.g(self.origin, "config", "receive.autogc", "false")
            subprocess.run(["git", "clone", "-q", str(self.origin), str(self.seed)], check=True, env={**os.environ, **IDENT})
            self.g(self.seed, "checkout", "-q", "-B", "main")
            aws = self.seed / "deploy" / "aws"
            (aws / "standin.py").write_text(STANDIN)
            (aws / "pilot-rollout.sh").write_text(WRAPPER.format(name="pilot-rollout.sh"))
            (aws / "rollout" / "approved-stops.json").write_text("[]\n")
            self.release = self.commit("the rollout script stands in for the pilot")
            if real_change is None:
                self.put(".gitignore", (self.seed / ".gitignore").read_text() + "target-docs-only-change\n")
            else:
                real_change(self.seed)
        else:
            subprocess.run(["git", "init", "-q", "--bare", "-b", "main", str(self.origin)], check=True)
            self.g(self.origin, "config", "receive.autogc", "false")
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
            (aws / "push-images.sh").write_text('#!/usr/bin/env bash\nprintf "%s\\n" "$*" >> "$FAKE/pushes"\necho "pushing to 192.0.2.77"\n[ ! -e "$FAKE/push-fails" ]\n')
            if page:
                (aws / "page-release.sh").write_text(WRAPPER.format(name="page-release.sh"))
            (aws / "rollout" / "auto_input.py").write_text(FAKE_AUTO_INPUT)
            (self.seed / "check" / "ci_release_evidence.py").write_text(FAKE_EVIDENCE)
            self.commit("the deploy scripts and their stand-ins")
            self.put("crates/change.rs", "one\n")
        self.to = self.commit("a change to deploy")
        self.checkout = tmp / "checkout"
        subprocess.run(["git", "clone", "-q", "--branch", "main", str(self.origin), str(self.checkout)], check=True, env={**os.environ, **IDENT})
        self.save({"issues": [], "deployments": [], "runs": [], "jobs": {}, "dispatches": [], "calls": [], "main": self.to, "labels": ["deploy-halt"]})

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

    def deployed(self, sha, kind="stack", states=("in_progress", "success"), rollout="auto-earlier", many=1, ago=0):
        st = self.state()
        for _ in range(many):
            d = {"id": 500 + len(st["deployments"]), "sha": sha, "ref": sha, "environment": "pilot", "task": "deploy", "description": f"rollout {rollout}",
                 "payload": {"rollout": rollout}, "statuses": []}
            for s in states:
                d["statuses"].append({"state": s, "description": (f"{kind} {rollout}" if s == "success" else f"running {rollout}"), "environment": "pilot", "created_at": stamp(ago)})
            st["deployments"].append(d)
        self.save(st)

    def issue(self, title, state="open", body="", labels=("deploy-halt",)):
        st = self.state()
        st["issues"].append({"number": len(st["issues"]) + 1, "title": title, "body": body, "labels": list(labels), "state": state, "comments": []})
        self.save(st)

    def run(self, workflow, sha, status="completed", conclusion="success", event="push", jobs=None, ago=0, branch="main"):
        st = self.state()
        rid = 8000 + len(st["runs"])
        st["runs"].append({"id": rid, "workflow": workflow, "head_sha": sha, "status": status, "conclusion": conclusion, "event": event,
                           "head_branch": branch, "created_at": stamp(ago), "updated_at": stamp()})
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
        env = {k: v for k, v in os.environ.items() if k not in ("AWS_PROFILE", "GH_TOKEN", "GITHUB_TOKEN", "FBX_DEPLOY_ACCEPT", "FBX_PILOT_RELEASE")}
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


PLAN_SAID = "PLAN record-format,edited-migration:crates/fbx-io/migrations/V1__journal.sql\nrecord-format: a record format or rule version declaration changed: crates/fbx-journal/src/record.rs:pub const RECORD_FORMAT: u64 = 2\nedited-migration:crates/fbx-io/migrations/V1__journal.sql: crates/fbx-io/migrations/V1__journal.sql is edited, a released migration never changes\n"
PLAN_NAMES = "record-format,edited-migration:crates/fbx-io/migrations/V1__journal.sql"
PLAN_SENTENCE = "The only way on is a pull request that removes the cause."
PLAN_BODY = "stops: tasks:sshd,migration:V30\ncommit: x\nreason: plan\n"


def a_blocking_stop_opens_one_plan_issue_per_head(tmp):
    problems = []
    r = Rig(tmp / "plan")
    r.touch("auto-said", PLAN_SAID)
    r.touch("auto-rc", "3")
    rc, out = r.go()
    issues = r.open_issues()
    title = f"deploy-plan: {r.to[:12]} cannot deploy"
    if rc != 0 or r.calls() or r.posted() or len(issues) != 1 or f"PLAN {PLAN_NAMES}" not in out.splitlines() or "changes on the host" in out:
        problems.append(f"a PLAN answer should print the names line alone, stop with exit 0 and open one plan issue with no deploy: {rc} {len(issues)} {out[-300:]}")
    elif issues[0]["title"] != title or issues[0]["labels"] != ["deploy-plan"] or PLAN_SENTENCE not in issues[0]["body"] \
            or "record-format: a record format or rule version declaration changed" not in issues[0]["body"] \
            or "a released migration never changes" not in issues[0]["body"]:
        problems.append(f"the plan issue should be labelled deploy-plan, titled '{title}' and carry each why line and the sentence: {issues[0]}")
    if "deploy-plan" not in r.state().get("labels", []):
        problems.append(f"the deploy-plan label should be created: {r.state().get('labels')}")
    if [c for c in r.lines("evidence-calls.jsonl") if c[0] == "needs-snapshots"]:
        problems.append(f"a PLAN answer should stop before needs-snapshots: {r.lines('evidence-calls.jsonl')}")
    rc, out = r.go()
    if rc != 0 or len(r.state()["issues"]) != 1 or r.calls():
        problems.append(f"a second run on the same head should open no second plan issue: {rc} {len(r.state()['issues'])} {out[-300:]}")
    return problems


def a_plan_issue_does_not_stop_a_later_head(tmp):
    problems = []
    r = Rig(tmp / "plan-later")
    r.touch("auto-said", PLAN_SAID)
    r.touch("auto-rc", "3")
    rc, out = r.go()
    if rc != 0 or len(r.open_issues()) != 1 or r.calls():
        return [f"the first head should open one plan issue and deploy nothing: {rc} {len(r.open_issues())} {out[-300:]}"]
    r.touch("auto-said", "AUTO stack")
    r.touch("auto-rc", "0")
    nxt = r.advance()
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    issues = r.state()["issues"]
    if rc != 0 or len(calls) != 1 or calls[0]["argv"][2] != nxt or len(issues) != 1 or issues[0]["state"] != "open" \
            or issues[0]["labels"] != ["deploy-plan"] or issues[0]["comments"]:
        problems.append(f"an open deploy-plan issue for an older head should never stop a later head, and must stay untouched: {rc} {calls[-1:]} {issues} {out[-300:]}")
    return problems


def an_old_plan_halt_issue_does_not_stop_a_run(tmp):
    problems = []
    r = Rig(tmp / "old-plan")
    r.deployed(r.release)
    r.issue("deploy-halt (plan): abc needs a person to accept its stops", body=PLAN_BODY)
    rc, out = r.go()
    issues = r.state()["issues"]
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or len(issues) != 1 or issues[0]["state"] != "open" \
            or issues[0]["labels"] != ["deploy-halt"] or issues[0]["comments"]:
        problems.append(f"an open legacy plan halt should neither stop a run nor be touched: {rc} {r.calls('pilot-rollout.sh')} {issues} {out[-300:]}")
    q = Rig(tmp / "old-plan-lookup")
    q.deployed(q.release)
    rid = "auto-20261225-010203-abcdef12"
    q.deployed(q.to, states=("in_progress", "failure"), rollout=rid)
    q.issue(f"deploy-halt (plan): {q.to[:12]} needs a person [rollout {rid}]", body=PLAN_BODY)
    rc, out = q.go()
    issues = q.open_issues()
    legacy = [i for i in issues if i["title"].startswith("deploy-halt (plan):")]
    halts = [i for i in issues if i["title"].startswith("deploy-halt (host unknown)")]
    if rc != 1 or q.calls() or len(legacy) != 1 or len(halts) != 1 or f"[rollout {rid}]" not in halts[0]["title"]:
        problems.append(f"a legacy plan halt naming a rollout should be ignored by the rollout lookup: {rc} {issues} {out[-300:]}")
    return problems


def the_runner_closes_no_issue(tmp):
    problems = []
    r = Rig(tmp / "no-close")
    r.touch("auto-said", PLAN_SAID)
    r.touch("auto-rc", "3")
    r.go()
    r.touch("auto-said", "AUTO stack")
    r.touch("auto-rc", "0")
    r.advance()
    rc, out = r.go()
    issues = r.state()["issues"]
    touched = [c for c in r.state()["calls"] if c[:2] in (["issue", "close"], ["issue", "edit"])]
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or len(issues) != 1 or issues[0]["state"] != "open" \
            or issues[0]["comments"] or touched:
        problems.append(f"a successful deploy should leave every issue open and untouched: {rc} {r.calls('pilot-rollout.sh')} {issues} {touched} {out[-300:]}")
    return problems


def a_classifier_error_opens_a_plan_issue_not_a_halt(tmp):
    problems = []
    e = Rig(tmp / "input-error")
    e.touch("auto-said", "the input builder broke at 10.20.30.40 for account 688090942172")
    e.touch("auto-rc", "2")
    rc, out = e.go()
    issues = e.open_issues()
    title = f"deploy-plan: {e.to[:12]} input error"
    if rc != 1 or e.calls() or len(issues) != 1 or issues[0]["title"] != title or issues[0]["labels"] != ["deploy-plan"]:
        problems.append(f"an input builder error should open one deploy-plan issue and deploy nothing: {rc} {out[-300:]}")
    elif "input builder broke" in issues[0]["body"] + out or "reason: input-error" not in issues[0]["body"] or PLAN_SENTENCE not in issues[0]["body"] \
            or any(i["title"].startswith("deploy-halt") for i in e.state()["issues"]):
        problems.append(f"the input plan issue should carry the reason code and not the builder's output, with no deploy-halt: {issues[0]['body']} {out[-300:]}")
    rc, out = e.go()
    if rc != 1 or len(e.state()["issues"]) != 1 or e.calls():
        problems.append(f"a second run on the same head should open no second input plan issue: {rc} {e.state()['issues']} {out[-300:]}")
    for label, said in (("quote", "PLAN tasks:'sshd',$(reboot)\ntasks:'sshd': x\n$(reboot): y\n"),
                        ("one-line", "PLAN stack-unit (the unit changes); chrony (chrony changes)\n"),
                        ("unexplained", "PLAN stack-unit,chrony\nstack-unit: the unit changes\n")):
        q = Rig(tmp / f"plan-{label}")
        q.touch("auto-said", said)
        q.touch("auto-rc", "3")
        rc, out = q.go()
        issues = q.open_issues()
        if rc != 1 or q.calls() or len(issues) != 1 or issues[0]["title"] != f"deploy-plan: {q.to[:12]} input error" or "reboot" in issues[0]["body"] or "sshd" in issues[0]["body"] or "chrony" in issues[0]["body"]:
            problems.append(f"{label}: a PLAN answer outside the names-line contract should open an input plan issue that quotes none of it: {rc} {issues} {out[-300:]}")
    o = Rig(tmp / "order")
    rc, out = o.go()
    if rc != 0 or o.order() != ["runs", "auto_input", "evidence needs-snapshots", "evidence gate"]:
        problems.append(f"a stack deploy should confirm the release, class the change, then ask needs-snapshots and the gate: {rc} {o.order()} {out[-300:]}")
    return problems


def a_reviewed_stop_deploys_with_no_dispatch_and_no_issue(tmp):
    problems = []
    r = Rig(tmp / "reviewed")
    r.touch("auto-said", "AUTO stack\nNOTE stack-unit: the task 'The stack's unit' changes on the host\n"
                         "NOTE host-commands:the-stack-s-settings: the task 'The stack's settings' changes in the play, which runs as root on the host\n")
    r.touch("auto-rc", "0")
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    issues = r.state()["issues"]
    deps = deployment_states(r)
    rid = calls[0]["argv"][0] if calls else "?"
    desc = r.state()["deployments"][0].get("description") if r.state()["deployments"] else ""
    payload = r.state()["deployments"][0].get("payload", {}) if r.state()["deployments"] else {}
    want_stops = [{"name": "stack-unit", "why": "the task 'The stack's unit' changes on the host"},
                  {"name": "host-commands:the-stack-s-settings", "why": "the task 'The stack's settings' changes in the play, which runs as root on the host"}]
    if rc != 0 or len(calls) != 1 or r.state()["dispatches"] or issues or "AUTO stack" not in out.splitlines() \
            or not any(ln.startswith("NOTE stack-unit: ") for ln in out.splitlines()) \
            or not any(ln.startswith("NOTE host-commands:the-stack-s-settings: ") for ln in out.splitlines()) \
            or not (desc or "").startswith(f"stack rollout {rid}") or "(2 reviewed stops)" not in (desc or "") or "NOTE" in (desc or "") \
            or payload.get("reviewed_stops") != want_stops or len(deps) != 1 or deps[0][1] != ["in_progress", "success"]:
        problems.append(f"a reviewed stop should deploy once with its NOTE lines in the run log, the payload and a kind/id/count description, with no dispatch and no issue: {rc} {out[-300:]} {desc} {payload} {deps} {issues}")
    return problems


def a_reviewed_stop_description_fits_the_deployment_api(tmp):
    problems = []
    r = Rig(tmp / "desc-cap")
    r.touch("auto-said", "AUTO stack\nNOTE stack-unit: " + "x" * 100 + "\nNOTE chrony: " + "y" * 100 + "\n")
    r.touch("auto-rc", "0")
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    deps = r.state()["deployments"]
    desc = deps[0].get("description") if deps else None
    payload = deps[0].get("payload", {}) if deps else {}
    rid = calls[0]["argv"][0] if calls else "?"
    want = [{"name": "stack-unit", "why": "x" * 100}, {"name": "chrony", "why": "y" * 100}]
    if rc != 0 or len(calls) != 1 or len(deps) != 1 or not isinstance(desc, str) or len(desc) > 140 \
            or not desc.startswith(f"stack rollout {rid}") or "(2 reviewed stops)" not in desc or "NOTE" in desc \
            or payload.get("reviewed_stops") != want:
        problems.append(f"a reviewed stop whose NOTE lines exceed 140 characters should still record a deployment with a description within the API limit naming the kind, rollout and count, and the full notes in the payload: {rc} {desc!r} {payload} {out[-300:]}")
    q = Rig(tmp / "desc-cap-long")
    long_name = "host-commands:" + "a" * 70
    q.touch("auto-said", "AUTO stack\nNOTE stack-unit: the unit changes\nNOTE " + long_name + ": the task changes\n")
    q.touch("auto-rc", "0")
    rc, out = q.go()
    calls = q.calls("pilot-rollout.sh")
    deps = q.state()["deployments"]
    desc = deps[0].get("description") if deps else None
    payload = deps[0].get("payload", {}) if deps else {}
    rid = calls[0]["argv"][0] if calls else "?"
    want = [{"name": "stack-unit", "why": "the unit changes"}, {"name": long_name, "why": "the task changes"}]
    if rc != 0 or len(calls) != 1 or len(deps) != 1 or not isinstance(desc, str) or len(desc) > 140 \
            or not desc.startswith(f"stack rollout {rid}") or "(2 reviewed stops)" not in desc or "NOTE" in desc or long_name in desc \
            or payload.get("reviewed_stops") != want:
        problems.append(f"a reviewed stop with a very long stop name should fit the deployment description within 140 characters and keep the full name and why in the payload: {rc} {desc!r} {payload} {out[-300:]}")
    return problems


def every_reviewed_stop_note_survives_in_the_deployment_payload(tmp):
    problems = []
    r = Rig(tmp / "payload-stops")
    stops = [
        ("host-commands:install-the-pilot-caddy-service-and-reload-it-on-the-host",
         "deploy/aws/ansible/pilot-site.yml, which the task 'Install the pilot Caddy service and reload it' runs on the host, changed"),
        ("host-commands:set-up-the-backup-and-sealing-units-with-their-timers",
         "deploy/aws/ansible/pilot-backup.yml, which the task 'Set up the backup and sealing units with their timers' runs on the host, changed"),
        ("host-commands:write-the-pilot-compose-override-and-restart-every-service",
         "deploy/aws/ansible/pilot-compose.yml, which the task 'Write the pilot compose override and restart every service' runs on the host, changed"),
    ]
    r.touch("auto-said", "AUTO stack\n" + "".join(f"NOTE {name}: {why}\n" for name, why in stops))
    r.touch("auto-rc", "0")
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    issues = r.state()["issues"]
    deps = r.state()["deployments"]
    desc = deps[0].get("description") if deps else ""
    payload = deps[0].get("payload", {}) if deps else {}
    rid = calls[0]["argv"][0] if calls else "?"
    want = [{"name": name, "why": why} for name, why in stops]
    creates = [c for c in r.posted() if len(c) > 3 and c[3].endswith("/deployments")]
    statuses = [c for c in r.posted() if len(c) > 3 and "/statuses" in c[3]]
    if rc != 0 or len(calls) != 1 or calls[0]["argv"][1] != "all" or issues \
            or len(deps) != 1 or [s["state"] for s in deps[0]["statuses"]] != ["in_progress", "success"] \
            or not isinstance(desc, str) or len(desc) > 140 or not desc.startswith(f"stack rollout {rid}") \
            or "(3 reviewed stops)" not in desc or "NOTE" in desc \
            or any(name in desc or why in desc for name, why in stops) \
            or payload.get("reviewed_stops") != want \
            or len(creates) != 1 or len(statuses) != 2:
        problems.append(f"every reviewed stop note should survive untruncated under payload.reviewed_stops in the one deployment-create call, with only kind, rollout and the count in the description: {rc} {desc!r} {payload} {len(creates)} {len(statuses)} {out[-300:]}")
    return problems


def a_plan_after_an_input_error_on_the_same_head_opens_its_own_issue(tmp):
    problems = []
    r = Rig(tmp / "plan-kinds")
    r.touch("auto-said", "the input builder broke at 10.20.30.40 for account 688090942172")
    r.touch("auto-rc", "2")
    rc, out = r.go()
    err_title = f"deploy-plan: {r.to[:12]} input error"
    plan_title = f"deploy-plan: {r.to[:12]} cannot deploy"
    issues = r.state()["issues"]
    if rc != 1 or len(issues) != 1 or issues[0]["title"] != err_title or issues[0]["labels"] != ["deploy-plan"] or r.calls():
        return [f"the input error should open its own deploy-plan issue first: {rc} {issues} {out[-300:]}"]
    r.touch("auto-said", PLAN_SAID)
    r.touch("auto-rc", "3")
    rc, out = r.go()
    issues = r.state()["issues"]
    if rc != 0 or [i["title"] for i in issues] != [err_title, plan_title] or r.calls() \
            or any(i["labels"] != ["deploy-plan"] or i["state"] != "open" for i in issues):
        problems.append(f"a PLAN on the same head after an input error should open its own cannot-deploy issue: {rc} {[i['title'] for i in issues]} {out[-300:]}")
    rc, out = r.go()
    if rc != 0 or len(r.state()["issues"]) != 2 or r.calls():
        problems.append(f"a second PLAN on the same head should open no third issue: {rc} {len(r.state()['issues'])} {out[-300:]}")
    q = Rig(tmp / "plan-kinds-reverse")
    q.touch("auto-said", PLAN_SAID)
    q.touch("auto-rc", "3")
    rc, out = q.go()
    issues = q.state()["issues"]
    if rc != 0 or len(issues) != 1 or issues[0]["title"] != f"deploy-plan: {q.to[:12]} cannot deploy" or q.calls():
        return problems + [f"the first PLAN should open its issue: {rc} {issues} {out[-300:]}"]
    q.touch("auto-said", "the input builder broke")
    q.touch("auto-rc", "2")
    rc, out = q.go()
    titles = [i["title"] for i in q.state()["issues"]]
    if rc != 1 or titles != [f"deploy-plan: {q.to[:12]} cannot deploy", f"deploy-plan: {q.to[:12]} input error"] or q.calls():
        problems.append(f"an input error on the same head after a PLAN should open its own issue: {rc} {titles} {out[-300:]}")
    rc, out = q.go()
    if rc != 1 or len(q.state()["issues"]) != 2 or q.calls():
        problems.append(f"a second input error on the same head should open no third issue: {rc} {len(q.state()['issues'])} {out[-300:]}")
    return problems


def a_plan_issue_that_cannot_be_opened_fails_the_run_and_launches_nothing(tmp):
    problems = []
    for name, marker, want in (("issue", "gh-fail-issue-create", "could not open the deploy-plan issue"),
                               ("label", "gh-fail-label-create", "could not create the deploy-plan label")):
        r = Rig(tmp / f"plan-open-{name}")
        r.touch("auto-said", PLAN_SAID)
        r.touch("auto-rc", "3")
        r.touch(marker)
        rc, out = r.go()
        stop_lines = [ln for ln in out.splitlines() if "STOP:" in ln]
        if rc == 0 or len(stop_lines) != 1 or want not in stop_lines[0] or r.state()["issues"] or r.calls() \
                or r.state()["deployments"] or r.state()["dispatches"] or r.lines("evidence-calls.jsonl"):
            problems.append(f"{name}: a plan issue that cannot be opened should end non-zero with one line naming the failing call, open no issue and launch nothing: {rc} {out[-300:]} {r.state()['issues']}")
    e = Rig(tmp / "plan-open-input-error")
    e.touch("auto-said", "the input builder broke")
    e.touch("auto-rc", "2")
    e.touch("gh-fail-issue-create")
    rc, out = e.go()
    stop_lines = [ln for ln in out.splitlines() if "STOP:" in ln]
    if rc == 0 or len(stop_lines) != 1 or "could not open the deploy-plan issue" not in stop_lines[0] \
            or e.state()["issues"] or e.calls() or e.state()["deployments"]:
        problems.append(f"input error: a plan issue that cannot be opened should end non-zero with one line naming the failing call, open no issue and launch nothing: {rc} {out[-300:]}")
    return problems


def a_failed_rollout_still_opens_a_halt_that_blocks(tmp):
    problems = []
    r = Rig(tmp / "failed-halt")
    r.touch("pilot-rollout-out", "FAIL W8: exit 1; the journal shows where\n")
    r.touch("pilot-rollout-rc", "1")
    rc, out = r.go()
    issues = r.open_issues()
    if rc != 1 or r.calls() is None or len(r.calls("pilot-rollout.sh")) != 1 or len(issues) != 1 \
            or not issues[0]["title"].startswith("deploy-halt (failed)") or issues[0]["labels"] != ["deploy-halt"]:
        problems.append(f"a failed rollout should open one deploy-halt issue: {rc} {issues} {out[-300:]}")
    rc, out = r.go()
    if rc != 0 or "deploy-halt #" not in out or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"an open failed-rollout deploy-halt should stop the next run quietly: {rc} {out[-300:]}")
    return problems


DECLINE_REASON = "the host has 24.21 KB free, under 3145728 KB, which the backup needs"
DECLINE_OUT = (f"PASS U1: ok\nPASS U2: ok\nFAIL U3: {DECLINE_REASON}\n"
               f"STOP U3: exit 1; the journal /x/pilot-rollout-r.jsonl shows where; run the same command again to resume\nDECLINED U3: {DECLINE_REASON}\n")


def declines(rig, out=DECLINE_OUT, code="1"):
    rig.touch("pilot-rollout-out", out)
    rig.touch("pilot-rollout-rc", code)


def age(rig, seconds):
    st = rig.state()
    for d in st["deployments"]:
        for x in d["statuses"]:
            if "created_at" in x:
                x["created_at"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(calendar.timegm(time.strptime(x["created_at"], "%Y-%m-%dT%H:%M:%SZ")) - seconds))
    rig.save(st)


def goes_on(rig):
    for name in ("pilot-rollout-out", "pilot-rollout-rc"):
        (rig.fake / name).unlink(missing_ok=True)


def steps_before_the_play():
    text = (ROOT / "deploy" / "aws" / "pilot-rollout.sh").read_text()
    loop = re.search(r"^  for s in ([A-Z0-9 ]+); do$", text, re.M)
    steps = loop.group(1).split() if loop else []
    return steps[:steps.index("W8")] if "W8" in steps else []


def a_declined_rollout_opens_no_halt_and_the_next_run_retries(tmp):
    problems = []
    listed = re.search(r'^before_play=" ([A-Z0-9 ]+) "$', SCRIPT.read_text(), re.M)
    want = steps_before_the_play()
    if not want or not listed or listed.group(1).split() != want:
        problems.append(f"auto-deploy.sh should take a decline only at the steps pilot-rollout.sh's all runs before W8 ({want}): {listed.group(1) if listed else None}")
    r = Rig(tmp / "declined")
    declines(r)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    rid = calls[0]["argv"][0] if calls else "?"
    deps = deployment_states(r)
    if rc != 0 or len(calls) != 1 or r.state()["issues"] or len(deps) != 1 or deps[0][1] != ["in_progress", "inactive"]:
        problems.append(f"a rollout that declined at U3 and released its lock should end 0, record the deployment inactive and open no issue: {rc} {deps} {r.state()['issues']} {out[-300:]}")
    elif deps[0][2][-1] != f"declined {rid} at U3: refused":
        problems.append(f"the inactive status should name the rollout, the step and a reason code, and no rollout text: {deps[0][2]}")
    if "U3 DECLINED" not in out.splitlines() or "24.21" in out:
        problems.append(f"the Actions log should say '<step> DECLINED' and carry no text of the rollout: {out[-400:]}")
    goes_on(r)
    time.sleep(1.1)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    deps = deployment_states(r)
    if rc != 0 or len(calls) != 2 or calls[1]["argv"][0] == rid or calls[1]["argv"][1:3] != ["all", r.to] or r.state()["issues"] \
            or [d[1] for d in deps] != [["in_progress", "inactive"], ["in_progress", "success"]]:
        problems.append(f"the next run should retry main's head with a new rollout id and deploy it, with no issue: {rc} {[c['argv'][:3] for c in calls]} {deps} {out[-300:]}")
    return problems


def three_declines_in_a_row_open_one_notice_and_still_retry(tmp):
    problems = []
    r = Rig(tmp / "declined-three")
    declines(r)
    title = f"deploy-plan: {r.to[:12]} declined three times"
    for n in (1, 2):
        rc, out = r.go()
        if rc != 0 or r.state()["issues"] or len(r.calls("pilot-rollout.sh")) != n:
            problems.append(f"decline {n} of a head should open no issue: {rc} {r.state()['issues']} {out[-300:]}")
    age(r, 21660)
    rc, out = r.go()
    issues = r.state()["issues"]
    rid = r.calls("pilot-rollout.sh")[-1]["argv"][0] if r.calls("pilot-rollout.sh") else "?"
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 3 or len(issues) != 1 or issues[0]["title"] != title or issues[0]["labels"] != ["deploy-plan"] \
            or issues[0]["state"] != "open":
        problems.append(f"the third decline in a row of one head should open one issue labelled deploy-plan titled '{title}': {rc} {issues} {out[-300:]}")
    elif "declines in a row: 3\n" not in issues[0]["body"] or f"rollout {rid} at U3 (refused)" not in issues[0]["body"] or "24.21" in issues[0]["body"]:
        problems.append(f"the notice should count the declines and name the last rollout, step and reason code, and no rollout text: {issues[0]['body']}")
    age(r, 21660)
    rc, out = r.go()
    issues = r.state()["issues"]
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 4 or len(issues) != 1 or issues[0]["state"] != "open" or "declines in a row: 4\n" not in issues[0]["body"] \
            or any(i["title"].startswith("deploy-halt") for i in issues):
        problems.append(f"a fourth decline should still launch the rollout and update the one notice, opening no other issue: {rc} {issues} {out[-300:]}")
    goes_on(r)
    age(r, 21660)
    rc, out = r.go()
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 5 or [d[1][-1] for d in deployment_states(r)][-1] != "success" or len(r.open_issues()) != 1:
        problems.append(f"the open notice should never stop a run, and the run that passes deploys: {rc} {deployment_states(r)[-1:]} {out[-300:]}")
    s = Rig(tmp / "declined-heads")
    declines(s)
    s.go()
    s.go()
    s.advance()
    rc, out = s.go()
    if rc != 0 or s.state()["issues"] or len(s.calls("pilot-rollout.sh")) != 3:
        problems.append(f"declines of an older head should not count for a new head: {rc} {s.state()['issues']} {out[-300:]}")
    s.go()
    age(s, 21660)
    rc, out = s.go()
    titles = [i["title"] for i in s.state()["issues"]]
    if rc != 0 or titles != [f"deploy-plan: {s.to[:12]} declined three times"]:
        problems.append(f"three declines in a row of the new head should open its own notice only: {rc} {titles} {out[-300:]}")
    p = Rig(tmp / "declined-after-page", page=True)
    p.deployed(p.release)
    p.touch("auto-said", "AUTO page")
    p.touch("page-release-rc", "3")
    declines(p)
    p.go()
    rc, out = p.go()
    if rc != 0 or p.state()["issues"] or len(p.calls("pilot-rollout.sh")) != 2:
        problems.append(f"a page deployment left inactive because the page asked for the stack path is no decline and does not count: {rc} {p.state()['issues']} {out[-300:]}")
    age(p, 21660)
    rc, out = p.go()
    titles = [i["title"] for i in p.state()["issues"]]
    if rc != 0 or titles != [f"deploy-plan: {p.to[:12]} declined three times"]:
        problems.append(f"three stack declines in a row between page fallbacks should open the notice: {rc} {titles} {deployment_states(p)} {out[-300:]}")
    return problems


def a_failure_after_the_play_still_opens_a_blocking_halt(tmp):
    problems = []
    r = Rig(tmp / "declined-then-failed")
    declines(r)
    rc, out = r.go()
    if rc != 0 or r.state()["issues"]:
        problems.append(f"the decline before the failure should open nothing: {rc} {r.state()['issues']} {out[-300:]}")
    declines(r, "PASS U1: ok\nFAIL W8: the play failed\nSTOP W8: exit 1; the journal shows where\n")
    rc, out = r.go()
    issues = r.open_issues()
    if rc != 1 or len(issues) != 1 or not issues[0]["title"].startswith("deploy-halt (failed): stack rollout exited 1 at W8") \
            or issues[0]["labels"] != ["deploy-halt"] or [d[1] for d in deployment_states(r)] != [["in_progress", "inactive"], ["in_progress", "failure"]]:
        problems.append(f"a failure at the play after a decline should record a failure and open one blocking deploy-halt issue: {rc} {issues} {deployment_states(r)} {out[-300:]}")
    goes_on(r)
    rc, out = r.go()
    if rc != 0 or "deploy-halt #" not in out or len(r.calls("pilot-rollout.sh")) != 2:
        problems.append(f"the halt should stop the next run quietly: {rc} {out[-300:]}")
    for label, said, code in (
            ("at the play", "FAIL W8: x\nSTOP W8: exit 1; y\nDECLINED W8: x\n", "1"),
            ("after the play", "FAIL U9: x\nSTOP U9: exit 1; y\nDECLINED U9: x\n", "1"),
            ("not the last line", f"FAIL U3: x\nSTOP U3: exit 1; y\nDECLINED U3: x\nFAIL W1: z\n", "1"),
            ("another step", "FAIL C2: x\nSTOP C2: exit 1; y\nDECLINED U3: x\n", "1"),
            ("another exit", "FAIL U3: x\nSTOP U3: exit 43; y\nDECLINED U3: x\n", "1"),
            ("no stop line", "FAIL U3: x\nDECLINED U3: x\n", "1"),
            ("not dropped", "FAIL U3: x\nSTOP U3: exit 1; y\nNOT DECLINED U3: the host lock was not dropped\n", "1"),
            ("interrupted", DECLINE_OUT, "130"),
            ("terminated", DECLINE_OUT, "143")):
        f = Rig(tmp / f"declined-not-{label.replace(' ', '-')}")
        declines(f, said, code)
        rc, out = f.go()
        issues = f.open_issues()
        if rc != 1 or len(issues) != 1 or not issues[0]["title"].startswith("deploy-halt (failed)") or [d[1] for d in deployment_states(f)] != [["in_progress", "failure"]]:
            problems.append(f"{label}: a DECLINED line that is not the last word of a stop before the play should be a failure with a blocking halt: {rc} {issues} {deployment_states(f)} {out[-300:]}")
    return problems


def a_live_stack_with_a_failed_smoke_is_the_next_releases_base(tmp):
    problems = []
    r = Rig(tmp / "failed-smoke")
    r.deployed(r.release)
    live = r.to
    r.touch("pilot-rollout-out", "PASS W8: serving\nSTOP U9: exit 1; the journal shows where\n")
    r.touch("pilot-rollout-rc", "1")
    journal = [
        {"step": "W8", "event": "end", "exit": 0},
        {"step": "U9", "event": "end", "exit": 1},
    ]
    r.touch("rollout-journal", json.dumps(journal + [{"step": "all", "event": "live-closed"}]))
    rc, out = r.go()
    deps = deployment_states(r)
    issues = r.open_issues()
    if rc != 1 or len(deps) != 2 or deps[-1][:2] != (live, ["in_progress", "success"]) or not deps[-1][2][-1].startswith("stack "):
        problems.append(f"failed U9 should fail the run and still record that the new stack is live: exit {rc}, deployment states {[d[1] for d in deps]}")
    if len(issues) != 1 or issues[0]["labels"] != ["deploy-plan"] or any(
            part not in issues[0]["body"] for part in (f"commit: {live}", "failing step: U9", "(exit 1)")):
        problems.append(f"failed U9 should open one deploy-plan notice with the live commit, failing step and exit: {[i['labels'] for i in issues]}")
    goes_on(r)
    (r.fake / "rollout-journal").unlink()
    later = r.advance()
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 2 or calls[-1]["input"]["from"] != live or calls[-1]["argv"][2] != later:
        problems.append(f"the next head should deploy from the live commit with the smoke issue still open: exit {rc}, {len(calls)} rollout calls")

    held = Rig(tmp / "failed-smoke-lock-unconfirmed")
    held.deployed(held.release)
    held.touch("pilot-rollout-out", "PASS W8: serving\nSTOP U9: exit 1; the journal shows where\n")
    held.touch("pilot-rollout-rc", "1")
    held.touch("rollout-journal", json.dumps(journal))
    rc, out = held.go()
    issues = held.open_issues()
    deps = deployment_states(held)
    if rc != 1 or len(deps) != 2 or deps[-1][:2] != (held.to, ["in_progress", "success"]) or len(issues) != 1 \
            or issues[0]["labels"] != ["deploy-halt"] or "host lock" not in issues[0]["body"]:
        problems.append(f"without a confirmed lock drop, record the live stack and halt on the host lock: exit {rc}, states {[d[1] for d in deps]}")
    return problems


def a_writer_stop_finding_names_the_deploy_issue(tmp):
    problems = []
    r = Rig(tmp / "writer-stops")
    r.deployed(r.release)
    line = "FAIL writer-stops: 2 during the rollout at 2027-01-01T19:07:23.120000000Z, 2027-01-01T19:08:27.450000000Z"
    r.touch("pilot-rollout-out", f"PASS W8: serving\n{line}\nSTOP U7: the comparison failed with exit 35\n")
    r.touch("pilot-rollout-rc", "35")
    r.touch("rollout-journal", json.dumps([{"step": "W8", "event": "end", "exit": 0}, {"step": "U7", "event": "end", "exit": 35},
                                           {"step": "all", "event": "live-closed"}]))
    rc, out = r.go()
    issues = r.open_issues()
    if rc != 1 or len(issues) != 1 or issues[0]["labels"] != ["deploy-plan"]:
        problems.append(f"a writer stop after W8 should fail the run and open one deploy-plan notice: {rc} {[(i['labels'], i['title']) for i in issues]} {out[-300:]}")
    elif "writer stopped during the rollout" not in issues[0]["title"] or line not in issues[0]["body"]:
        problems.append(f"the notice's title should say the writer stopped during the rollout and its body should carry the finding: {issues[0]['title']!r} {issues[0]['body'][-400:]!r}")
    plain = Rig(tmp / "no-writer-stops")
    plain.deployed(plain.release)
    plain.touch("pilot-rollout-out", "PASS W8: serving\nFAIL images: lease epoch 3344 -> 3346, want unchanged\nSTOP U7: the comparison failed with exit 29\n")
    plain.touch("pilot-rollout-rc", "29")
    plain.touch("rollout-journal", json.dumps([{"step": "W8", "event": "end", "exit": 0}, {"step": "U7", "event": "end", "exit": 29},
                                               {"step": "all", "event": "live-closed"}]))
    plain.go()
    issues = plain.open_issues()
    if len(issues) != 1 or "writer stopped" in issues[0]["title"]:
        problems.append(f"a finding other than writer-stops should not say the writer stopped: {[i['title'] for i in issues]}")
    return problems


def a_tooling_release_records_itself_and_touches_no_host(tmp):
    problems = []
    r = Rig(tmp / "tooling", page=True)
    r.deployed(r.release)
    r.touch("auto-said", "AUTO tooling")
    rc, out = r.go()
    pages, stacks = r.calls("page-release.sh"), r.calls("pilot-rollout.sh")
    if rc != 0 or pages or stacks or "AUTO tooling" not in out:
        problems.append(f"AUTO tooling should run neither page-release.sh nor a rollout and pass: {rc} {pages} {stacks} {out[-300:]}")
    if r.lines("evidence-calls.jsonl") or r.posted() == []:
        problems.append(f"AUTO tooling should ask for no page or stack evidence and still record a deployment: {r.lines('evidence-calls.jsonl')} {len(r.posted())}")
    deps = deployment_states(r)
    if len(deps) != 2 or deps[-1][1] != ["in_progress", "success"] or not (deps[-1][2][-1] or "").startswith("tooling auto-"):
        problems.append(f"a tooling deploy should record its deployment as tooling: {deps}")
    r.touch("auto-said", "AUTO stack")
    r.advance()
    rc, out = r.go()
    stacks = r.calls("pilot-rollout.sh")
    inputs = r.lines("auto-input-calls.jsonl")
    if rc != 0 or len(stacks) != 1 or stacks[0]["input"]["from"] != r.release:
        problems.append(f"a tooling deploy must not become the next rollout's base: {rc} {stacks} {out[-300:]}")
    if any("--page-live" in args for args in inputs):
        problems.append(f"a tooling deploy must not make a page release live: {inputs}")
    return problems


def a_rollout_script_older_than_the_close_is_closed_by_the_runner_after_w8(tmp):
    problems = []
    r = Rig(tmp / "old-rollout-script")
    r.deployed(r.release)
    r.touch("pilot-rollout-out", "PASS W8: serving\nSTOP U7: exit 32; the journal shows where\n")
    r.touch("pilot-rollout-rc", "32")
    r.touch("rollout-journal", json.dumps([{"step": "W8", "event": "end", "exit": 0}, {"step": "U7", "event": "end", "exit": 32}]))
    r.touch("close-drops", "")
    rc, out = r.go()
    issues = r.open_issues()
    deps = deployment_states(r)
    if len(r.calls("pilot-rollout.sh close")) != 1:
        problems.append(f"after W8 passed and no close was recorded, the runner should ask its own copy of the rollout script to close once: {len(r.calls('pilot-rollout.sh close'))}")
    if rc != 1 or len(deps) != 2 or deps[-1][:2] != (r.to, ["in_progress", "success"]) or len(issues) != 1 or issues[0]["labels"] != ["deploy-plan"]:
        problems.append(f"a U7 failure after W8 with the lock dropped by the runner should record the live stack and open a notice that halts nothing: exit {rc}, states {[d[1] for d in deps]}, {[i['labels'] for i in issues]}")
    held = Rig(tmp / "old-rollout-script-held")
    held.deployed(held.release)
    held.touch("pilot-rollout-out", "PASS W8: serving\nSTOP U7: exit 32; the journal shows where\n")
    held.touch("pilot-rollout-rc", "32")
    held.touch("rollout-journal", json.dumps([{"step": "W8", "event": "end", "exit": 0}, {"step": "U7", "event": "end", "exit": 32}]))
    held.touch("close-rc", "1")
    rc, out = held.go()
    issues = held.open_issues()
    if len(held.calls("pilot-rollout.sh close")) != 1 or len(issues) != 1 or issues[0]["labels"] != ["deploy-halt"] or "host lock" not in issues[0]["body"]:
        problems.append(f"a close the runner could not confirm should still halt on the host lock: {[i['labels'] for i in issues]}")
    return problems


def a_decline_does_not_become_the_pilots_release(tmp):
    import importlib.util
    problems = []
    r = Rig(tmp / "declined-release")
    r.deployed(r.release)
    declines(r)
    rc, out = r.go()
    if rc != 0 or r.state()["issues"]:
        problems.append(f"the decline should end 0 with no issue: {rc} {r.state()['issues']} {out[-300:]}")
    spec = importlib.util.spec_from_file_location("pilot_release", ROOT / "deploy" / "aws" / "rollout" / "pilot_release.py")
    reader = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(reader)

    def read(path):
        st = r.state()
        newest = list(reversed(st["deployments"]))
        m = re.fullmatch(r"deployments\?environment=pilot&per_page=100&page=([0-9]+)", path)
        if m:
            n = int(m.group(1))
            return [{k: v for k, v in d.items() if k != "statuses"} for d in newest[(n - 1) * 100 : n * 100]]
        m = re.fullmatch(r"deployments/([0-9]+)/statuses\?per_page=100", path)
        return list(reversed(next(d for d in st["deployments"] if d["id"] == int(m.group(1)))["statuses"]))

    sha, _, seen = reader.last_stack(read)
    if sha != r.release or seen != 2:
        problems.append(f"the release reader should still answer the last successful stack deployment {r.release[:12]} behind the decline: {sha} after {seen}")
    goes_on(r)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or "nothing to deploy" in out or len(calls) != 2 or calls[1]["release"] != r.release or calls[1]["input"]["from"] != r.release \
            or r.lines("auto-input-calls.jsonl")[-1][:2] != [r.release, r.to]:
        problems.append(f"the run after a decline should deploy main's head from the last successful stack deployment, never from the declined one: {rc} {calls[-1:]} {out[-300:]}")
    return problems


def a_head_that_keeps_declining_backs_off(tmp):
    problems = []
    text = SCRIPT.read_text()
    first = re.search(r"^decline_wait_s=([0-9]+)$", text, re.M)
    most = re.search(r"^decline_wait_max_s=([0-9]+)$", text, re.M)
    if not first or not most or int(first.group(1)) != 1800 or int(most.group(1)) != 21600:
        return [f"auto-deploy.sh should name its back-off bounds decline_wait_s=1800 and decline_wait_max_s=21600: {first and first.group(0)} {most and most.group(0)}"]
    r = Rig(tmp / "declined-back-off")
    declines(r)
    launched = 0
    for n, (older, runs) in enumerate(((0, True), (0, True), (0, False), (900, False), (960, True), (0, False), (1800, False), (1860, True),
                                       (7260, True), (14460, True), (10800, False), (10860, True), (10800, False), (10860, True))):
        age(r, older)
        rc, out = r.go()
        launched += runs
        calls = len(r.calls("pilot-rollout.sh"))
        waited = [l for l in out.splitlines() if l.startswith("WAIT decline back-off: ")]
        if rc != 0 or calls != launched or bool(waited) == runs or len(r.state()["deployments"]) != launched or [i for i in r.open_issues() if i["title"].startswith("deploy-halt")]:
            problems.append(f"run {n + 1}, {older} s after the last: the back-off should {'launch' if runs else 'print one WAIT decline back-off line, end 0 and launch nothing'}: {rc} {calls} of {launched} {out[-300:]}")
        time.sleep(1.1)
    r.advance()
    rc, out = r.go()
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != launched + 1 or "WAIT decline" in out:
        problems.append(f"a new head should reset the back-off and launch at once: {rc} {out[-300:]}")
    return problems


def a_real_rollout_declined_at_w1_is_retried_by_the_next_run(tmp):
    problems = []
    sys.path.insert(0, str(HERE))
    import pilot_rollout_selftest as rollout
    roll = rollout.RollRig(tmp / "joined-rollout")
    (roll.fake / "real-lock").touch()
    rollout.refuse_the_push(roll)
    env = {**os.environ, **roll.env, "PATH": f"{roll.bin}:{os.environ['PATH']}", "FAKE": str(roll.fake), "FBX_PILOT_CONFIG": str(roll.config), "AWS_PROFILE": "fbx-pilot"}
    r = Rig(tmp / "joined")
    r.touch("real-rollout.json", json.dumps({"script": str(roll.repo / "pilot-rollout.sh"), "root": str(roll.root), "commit": roll.commit, "input": str(roll.input), "env": env}))
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    rid = calls[0]["argv"][0] if calls else "?"
    deps = deployment_states(r)
    if rc != 0 or len(calls) != 1 or r.state()["issues"] or rollout.held_by(roll) is not None or len(deps) != 1 or deps[0][1] != ["in_progress", "inactive"] \
            or deps[0][2][-1] != f"declined {rid} at W1: refused" or "W1 DECLINED" not in out.splitlines():
        problems.append(f"the real rollout stopping at W1 on a refused push should end the run 0 with the deployment inactive, the host lock gone and no issue: {rc} {deps} {rollout.held_by(roll)} {r.state()['issues']} {out[-400:]}")
    (roll.fake / "push-fail-1").unlink()
    (roll.fake / "fail-play").touch()
    time.sleep(1.1)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    again = calls[-1]["argv"][0] if len(calls) == 2 else "?"
    w1 = [x for s, e, x in roll.steps(again) if s == "W1" and e == "end"]
    issues = r.open_issues()
    if len(calls) != 2 or again == rid or rollout.held_by(roll) != f"rollout-{again}" or w1 != [0] or not roll.began(again, "W8") \
            or rc != 1 or len(issues) != 1 or not issues[0]["title"].startswith("deploy-halt (failed): stack rollout exited 1 at W8"):
        problems.append(f"the next run should start a new rollout that takes the lock, passes W1 and goes on to the play, whose failure halts: {rc} {[c['argv'][:2] for c in calls]} {rollout.held_by(roll)} {w1} {issues} {out[-400:]}")
    return problems


def a_decline_keeps_a_person_resolved_failure_resolved(tmp):
    problems = []
    r = Rig(tmp / "declined-after-resolved")
    r.deployed(r.release)
    r.deployed(r.release, states=("in_progress", "failure"), rollout="auto-failed")
    r.issue("deploy-halt (failed): stack rollout exited 1 at W8 [rollout auto-failed]", state="closed")
    r.touch("page-state-out", "PAGE live " + "3" * 40 + "\n")
    declines(r)
    for n in (1, 2):
        rc, out = r.go()
        asked = r.calls("pilot-rollout.sh page-state")
        inputs = r.lines("auto-input-calls.jsonl")
        if rc != 0 or len(asked) != n or len(inputs) != n or "--page-live" not in inputs[-1] or "a person closed deploy-halt #1" not in out \
                or r.state()["issues"][1:] or len(r.calls("pilot-rollout.sh")) != n:
            problems.append(f"run {n}: a decline after a failure a person resolved should keep it resolved, so the page state still comes from the host: {rc} {len(asked)} {inputs} {out[-300:]}")
        time.sleep(1.1)
    return problems


def halt_in_force(tmp):
    problems = []
    r = Rig(tmp / "halt")
    r.issue("deploy-halt (failed): stack rollout exited 1 at W8 [rollout auto-x]")
    r.deployed(r.release, rollout="auto-x")
    rc, out = r.go()
    if rc != 0 or "deploy-halt issue #1" not in out or r.calls() or r.posted() or r.lines("evidence-calls.jsonl") or r.lines("auto-input-calls.jsonl"):
        problems.append(f"an open deploy-halt issue should stop the run quietly before any evidence, input or deploy: {rc} {out[-300:]}")
    closed = Rig(tmp / "halt-closed")
    closed.issue("deploy-halt (failed): an old one [rollout auto-old]", state="closed")
    rc, out = closed.go()
    if rc != 0 or len(closed.calls("pilot-rollout.sh")) != 1:
        problems.append(f"a closed deploy-halt issue should not stop a deploy: {rc} {out[-300:]}")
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


def late_asked(rig):
    return [c["argv"][0] for c in rig.calls("pilot-rollout.sh late")]


def a_finding_after_a_release_opens_one_issue_and_holds_nothing(tmp):
    problems = []
    for word in ("restarted", "failed", "gone"):
        r = Rig(tmp / f"late-{word}")
        r.deployed(r.release, rollout="auto-x")
        r.touch("late-out", f"LATE {word}: 192.0.2.77 said so\n")
        r.touch("late-rc", "3")
        r.touch("gh-fail-issue-create")
        rc, out = r.go()
        if rc != 1 or r.calls():
            problems.append(f"{word}: a finding whose issue cannot be opened should fail the run, so the next one asks again: {rc} {out[-300:]}")
        (r.fake / "gh-fail-issue-create").unlink()
        for want in ("auto-x", None):
            rc, out = r.go()
            issues = r.open_issues()
            want = want or r.calls("pilot-rollout.sh")[0]["argv"][0]
            if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or len(issues) != 1 or issues[0]["labels"] != ["deploy-plan"] or f"rollout: {want}\n" not in issues[0]["body"] \
                    or f"reason: late-{word} " not in issues[0]["body"] or "192.0.2.77" in issues[0]["body"] + out:
                problems.append(f"{word}: a finding on {want} should open or update one issue that is no halt, name the rollout and the reason and no tool text, and let the release go on: {rc} {issues} {out[-300:]}")
        rc, out = r.go()
        if rc != 0 or len(late_asked(r)) != 3:
            problems.append(f"{word}: a rollout whose finding is noted should not be read again: {rc} {late_asked(r)} {out[-300:]}")
    q = Rig(tmp / "late-ok")
    q.deployed(q.to, rollout="auto-x")
    q.touch("late-out", "LATE not due: 600 s to go\n")
    q.touch("late-rc", "75")
    for _ in range(2):
        rc, out = q.go()
    if rc != 0 or q.state()["issues"] or late_asked(q) != ["auto-x"] * 2:
        problems.append(f"a late check that is not due should be asked for again by the next run: {rc} {late_asked(q)} {out[-300:]}")
    (q.fake / "late-out").unlink()
    (q.fake / "late-rc").unlink()
    for _ in range(2):
        rc, out = q.go()
    if rc != 0 or "nothing to deploy" not in out or q.state()["issues"] or late_asked(q) != ["auto-x"] * 3:
        problems.append(f"a late check that found nothing should be made once: {rc} {late_asked(q)} {out[-300:]}")
    return problems


def first_miss_ago(record, seconds):
    lines = record.read_text().splitlines() if record.exists() else ["{}"]
    record.write_text("\n".join([json.dumps({**json.loads(lines[0]), "time": stamp(seconds)}, separators=(",", ":")), *lines[1:]]) + "\n")


def the_older_release_is_read_just_before_a_newer_rollout_begins(tmp):
    problems = []
    for name, said, code, issue, line in (("restarted", "LATE restarted: x", "3", "reason: late-restarted ", ""), ("waiting", "LATE waiting: x", "75", "", "found a records snapshot that failed under 20 minutes ago"),
                                          ("unread", "", "1", "", "gave no answer: exit-1 (miss 1; "), ("ok", "LATE ok: x", "0", "", "found no restart and no failed snapshot"),
                                          ("breach", "LATE breach: x", "46", "reason: late-breach ", "")):
        for path in ("stack", "page-then-stack"):
            r = Rig(tmp / f"before-{name}-{path}", page=True)
            r.deployed(r.release, rollout="auto-old")
            r.touch("late-out", "LATE not due: 600 s to go\n")
            r.touch("late-rc", "75")
            r.touch("late-now-out", said + "\n")
            r.touch("late-now-rc", code)
            if path != "stack":
                r.touch("auto-said", "AUTO page")
                r.touch("page-release-rc", "3")
            rc, out = r.go()
            issues = r.open_issues()
            if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or len(r.calls("pilot-rollout.sh late now")) != 1 or line not in out or "auto-deploy: PASS: stack rollout" not in out \
                    or len(issues) != bool(issue) or (issue and (issue not in issues[0]["body"] or issues[0]["labels"] != ["deploy-plan"])):
                problems.append(f"{name}, {path}: a newer rollout should first read the older release's host, whatever its age, note what it finds and go on: {rc} {issues} {out[-300:]}")
    p = Rig(tmp / "before-page", page=True)
    p.deployed(p.release, rollout="auto-old")
    p.touch("late-rc", "75")
    p.touch("late-out", "LATE not due: 600 s to go\n")
    p.touch("auto-said", "AUTO page")
    rc, out = p.go()
    if rc != 0 or p.calls("pilot-rollout.sh late now") or len(p.calls("page-release.sh")) != 1:
        problems.append(f"a page release restarts no exchange and needs no early reading: {rc} {out[-300:]}")
    d = Rig(tmp / "before-declined")
    d.deployed(d.release, rollout="auto-old")
    d.touch("late-rc", "75")
    d.touch("late-out", "LATE not due: 600 s to go\n")
    declines(d)
    d.go()
    (d.fake / "late-rc").unlink()
    (d.fake / "late-out").unlink()
    d.go()
    if len(d.calls("pilot-rollout.sh late now")) != 1 or late_asked(d) != ["auto-old"] * 2:
        problems.append(f"an early reading before a rollout that declined should leave the late reading due: {late_asked(d)}")
    return problems


def an_unread_late_reading_is_noted_on_the_third_in_a_row(tmp):
    problems = []
    for name, said, err, code, word in (("host", "", "FAIL late: the host's snapshots.sh exited non-zero 192.0.2.77", "1", "host-no-answer"),
                                        ("no-record", "", "FAIL late: this box holds no record of rollout auto-x", "1", "no-record"),
                                        ("early-exit", "LATE ok: x", "Unable to locate credentials 192.0.2.77", "254", "exit-254"),
                                        ("unnamed-code", "LATE other: x", "", "3", "exit-3")):
        r = Rig(tmp / f"unread-{name}")
        r.deployed(r.to, rollout="auto-x")
        r.touch("late-out", said + "\n")
        r.touch("late-err", err + "\n")
        r.touch("late-rc", code)
        for n in (1, 2, 3):
            rc, out = r.go()
            if rc != 0 or f"gave no answer: {word} (miss {n}; an issue comes at 3 or more over 20 minutes)" not in out or "nothing to deploy" not in out or r.state()["issues"] or "192.0.2.77" in out:
                problems.append(f"{name}: unread answer {n} should be said with its reason, hold nothing and open nothing: {rc} {r.state()['issues']} {out[-300:]}")
            shutil.rmtree(r.tmp / "logs", ignore_errors=True)
        record = r.tmp / "config" / "pilot-rollout-auto-x.jsonl"
        first_miss_ago(record, 1260)
        rc, out = r.go()
        issues = r.open_issues()
        kept = [(l["step"], l["event"], l["reason"], l["said"]) for l in map(json.loads, record.read_text().splitlines())] if record.exists() else []
        if rc != 0 or len(issues) != 1 or issues[0]["labels"] != ["deploy-plan"] or "reason: late-unread " not in issues[0]["body"] or f"last error: {word}\n" not in issues[0]["body"] \
                or "192.0.2.77" in issues[0]["body"] + out or kept != [("late", "unread", word, err)] * 4:
            problems.append(f"{name}: an unread answer after three misses and 20 minutes should open one issue that is no halt and names the last error, with each miss in the rollout's own record: {rc} {issues} {kept} {out[-300:]}")
    w = Rig(tmp / "unread-then-waiting")
    w.deployed(w.to, rollout="auto-x")
    w.touch("late-rc", "1")
    for _ in range(3):
        w.go()
    first_miss_ago(w.tmp / "config" / "pilot-rollout-auto-x.jsonl", 1260)
    w.touch("late-out", "LATE waiting: 192.0.2.77\n")
    w.touch("late-rc", "75")
    rc, out = w.go()
    if rc != 0 or "found a records snapshot that failed under 20 minutes ago" not in out or w.state()["issues"] or "192.0.2.77" in out:
        problems.append(f"a snapshot that has just failed should be read again later and open nothing yet: {rc} {w.state()['issues']} {out[-300:]}")
    w.touch("late-rc", "1")
    rc, out = w.go()
    if rc != 0 or "(miss 1; " not in out or w.state()["issues"]:
        problems.append(f"a readable answer between misses should start the count again: {rc} {w.state()['issues']} {out[-300:]}")
    q = Rig(tmp / "unread-then-released")
    q.deployed(q.release, rollout="auto-x")
    q.touch("late-rc", "1")
    rc, out = q.go()
    if rc != 0 or q.state()["issues"] or len(q.calls("pilot-rollout.sh")) != 1:
        problems.append(f"an unread answer should hold no release: {rc} {q.state()['issues']} {out[-300:]}")
    return problems


def an_old_snapshot_failure_that_recovered_is_noted_and_deploys_go_on(tmp):
    problems = []
    sys.path.insert(0, str(HERE))
    import pilot_rollout_selftest as rollout
    roll = rollout.RollRig(tmp / "old-breach-rollout")
    rollout.through(roll, ("5000000", "5001000", "5003000", "5006000"))
    rollout.snapshot_lines(roll, [rollout.FAILED_LINE, rollout.WORKS_LINE])
    (roll.fake / "clock").write_text("5090000\n")
    env = {**os.environ, **roll.env, "PATH": f"{roll.bin}:{os.environ['PATH']}", "FAKE": str(roll.fake), "FBX_PILOT_CONFIG": str(roll.config), "AWS_PROFILE": "fbx-pilot"}
    r = Rig(tmp / "old-breach")
    r.deployed(r.release, rollout="r", ago=86400)
    r.touch("real-late.json", json.dumps({"script": str(roll.repo / "pilot-rollout.sh"), "root": str(roll.root), "env": env}))
    r.touch("gh-fail-issue-create")
    rc, out = r.go()
    if rc != 1 or r.calls():
        problems.append(f"a breach whose issue cannot be opened should fail the run, so the next one asks again: {rc} {out[-300:]}")
    (r.fake / "gh-fail-issue-create").unlink()
    for n in range(2):
        rc, out = r.go()
        issues = r.state()["issues"]
        if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1 or len(issues) != 1 or issues[0]["labels"] != ["deploy-plan"] or "rollout: r\n" not in issues[0]["body"]:
            problems.append(f"run {n + 1}: a snapshot that failed and worked again since a rollout of a day ago should open one issue that is no halt and let the release go on: {rc} {issues} {out[-300:]}")
        (r.fake / "real-late.json").unlink(missing_ok=True)
    if len([l for l in roll.record("r") if (l["step"], l["event"]) == ("late", "breach")]) != 1:
        problems.append(f"the breach should be in the rollout's own record once: {roll.steps()[-4:]}")
    s = Rig(tmp / "second-breach")
    s.deployed(s.release, rollout="auto-x")
    s.issue(r.state()["issues"][0]["title"], body="rollout: older\n", labels=("deploy-plan",)) if r.state()["issues"] else None
    s.touch("late-out", "LATE breach: x\n")
    s.touch("late-rc", "46")
    rc, out = s.go()
    if rc != 0 or len(s.calls("pilot-rollout.sh")) != 1 or len(s.state()["issues"]) != 1 or "rollout: auto-x\n" not in s.state()["issues"][0]["body"]:
        problems.append(f"a later rollout's breach should update the open issue, not open a second one: {rc} {s.state()['issues']} {out[-300:]}")
    return problems


def no_late_check_once_a_newer_rollout_began(tmp):
    problems = []
    r = Rig(tmp / "late-superseded")
    r.deployed(r.release, rollout="auto-old")
    r.touch("late-out", "LATE not due: 600 s to go\n")
    r.touch("late-rc", "75")
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 1 or late_asked(r) != ["auto-old"]:
        problems.append(f"the next release should not wait for a late check that is not due: {rc} {len(calls)} {late_asked(r)} {out[-300:]}")
    r.go()
    if not calls or late_asked(r) != ["auto-old", calls[0]["argv"][0]]:
        problems.append(f"after a newer rollout only that one should be asked about: {late_asked(r)}")
    for name, kind, states, described, want in (("stack", "stack", ("in_progress", "success"), "stack rollout auto-new", ["auto-new"]),
                                                ("stack-failed", "stack", ("in_progress", "failure"), "stack rollout auto-new", []),
                                                ("declined", "stack", ("in_progress", "inactive"), "stack rollout auto-new", ["auto-old"]),
                                                ("page", "page", ("in_progress", "success"), "page rollout auto-new", ["auto-old"]),
                                                ("page-failed", "page", ("in_progress", "failure"), "page rollout auto-new", ["auto-old"])):
        n = Rig(tmp / f"late-newer-{name}")
        n.deployed(n.release, rollout="auto-old")
        n.deployed(n.release, kind=kind, states=states, rollout="auto-new")
        st = n.state()
        st["deployments"][-1]["description"] = described
        n.save(st)
        if states[-1] == "failure":
            n.issue("deploy-halt (failed): it exited 1 [rollout auto-new]", state="closed")
        rc, out = n.go()
        if rc != 0 or late_asked(n) != want:
            problems.append(f"{name}: with a newer deployment the late check should ask about {want}, the last rollout whose play restarted the exchange: {rc} {late_asked(n)} {out[-300:]}")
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
    s.run("upgrade-snapshots.yml", s.to, event="push")
    rc, out = s.go()
    if rc != 0 or s.state()["dispatches"] != [{"workflow": "upgrade-snapshots.yml", "ref": "main"}] or s.calls():
        problems.append(f"a successful run on main's head that this deploy did not start and that does not qualify should start one fresh run and never fall through to the gate: {rc} {s.state()['dispatches']} {out[-300:]}")
    if [c for c in s.lines("evidence-calls.jsonl") if len(c) == 1]:
        problems.append(f"needs-snapshots yes must never reach the evidence gate: {s.lines('evidence-calls.jsonl')}")
    d = Rig(tmp / "snapshots-stale-dispatch")
    d.touch("needs", "yes the newest snapshot run on main's head ended more than 36 h ago")
    d.run("upgrade-snapshots.yml", d.to, event="workflow_dispatch")
    st = d.state()
    st["runs"][-1]["updated_at"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - 40 * 3600))
    d.save(st)
    rc, out = d.go()
    if rc != 0 or d.state()["dispatches"] != [{"workflow": "upgrade-snapshots.yml", "ref": "main"}] or "WAIT upgrade-snapshots started" not in out.splitlines() or d.calls():
        problems.append(f"a successful snapshot dispatch on main's head older than the freshness limit should start a fresh run and print WAIT: {rc} {d.state()['dispatches']} {out[-300:]}")
    u = Rig(tmp / "snapshots-undated-dispatch")
    u.touch("needs", "yes the run has no end time")
    u.run("upgrade-snapshots.yml", u.to, event="workflow_dispatch")
    st = u.state()
    st["runs"][-1].pop("updated_at", None)
    u.save(st)
    rc, out = u.go()
    if rc != 1 or u.state()["dispatches"] or u.calls() or u.open_issues():
        problems.append(f"a successful snapshot dispatch on main's head with no end time should end the run 1 and never start another: {rc} {u.state()['dispatches']} {out[-300:]}")
    return problems


def ended(rig, conclusion):
    st = rig.state()
    st["runs"][-1].update({"status": "completed", "conclusion": conclusion, "updated_at": stamp()})
    rig.save(st)


def a_failed_upgrade_check_is_tried_once_more_then_named(tmp):
    problems = []
    for conclusion in ("failure", "cancelled", "timed_out"):
        r = Rig(tmp / f"red-{conclusion}")
        r.touch("needs", "yes the run on main's head is red")
        r.run("upgrade-snapshots.yml", r.to, conclusion="skipped", event="workflow_dispatch", branch="side")
        r.run("upgrade-snapshots.yml", r.to, conclusion=conclusion)
        for step, want in (("the first red run", "WAIT upgrade-snapshots started"), ("the second one queued", "WAIT upgrade-snapshots running")):
            rc, out = r.go()
            if rc != 0 or want not in out.splitlines() or len(r.state()["dispatches"]) != 1 or r.open_issues() or r.calls():
                problems.append(f"{conclusion}, {step}: want '{want}', one second run and no issue: {rc} {r.state()['dispatches']} {out[-300:]}")
        ended(r, conclusion)
        second = r.state()["runs"][-1]["id"]
        for step in ("after the second red run", "a later run on the same head"):
            rc, out = r.go()
            issues = r.open_issues()
            if rc != 0 or "PLAN upgrade-check" not in out.splitlines() or len(r.state()["dispatches"]) != 1 or r.calls() or r.posted() or len(issues) != 1 \
                    or issues[0]["labels"] != ["deploy-plan"] or r.to[:12] not in issues[0]["title"] or f"/actions/runs/{second}" not in issues[0]["body"]:
                problems.append(f"{conclusion}, {step}: want 'PLAN upgrade-check', no third run, no deploy and one deploy-plan issue naming run {second}: {rc} {issues} {out[-300:]}")
        r.touch("needs", "no a green run started by hand covers it")
        rc, out = r.go()
        if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1:
            problems.append(f"{conclusion}: once the evidence is there the head should deploy, its open issue blocks nothing: {rc} {out[-300:]}")
    return problems


def a_push_run_from_another_release_is_dispatched_again(tmp):
    problems = []
    for event, ago, code, dispatched in (("push", 3600, 0, 1), ("workflow_dispatch", 3600, 0, 1), ("workflow_dispatch", -60, 1, 0)):
        r = Rig(tmp / f"moved-{event}-{ago}")
        r.touch("needs", "yes the run on main's head upgraded from the release before")
        r.deployed(r.release)
        r.run("upgrade-snapshots.yml", r.to, event=event, ago=ago)
        rc, out = r.go()
        if rc != code or len(r.state()["dispatches"]) != dispatched or r.calls() or r.open_issues():
            problems.append(f"a green {event} run on the head that does not cover the pilot's release, started {ago} s before the pilot moved to it, should end {code} with "
                            f"{dispatched} new run(s) and no deploy: {rc} {r.state()['dispatches']} {out[-300:]}")
    return problems


def a_red_first_run_and_a_green_second_one_leave_a_note(tmp):
    r = Rig(tmp / "red-then-green")
    r.run("upgrade-snapshots.yml", r.to, conclusion="failure")
    r.run("upgrade-snapshots.yml", r.to, event="workflow_dispatch")
    rc, out = r.go()
    stops = (r.state()["deployments"] or [{"payload": {}}])[-1]["payload"].get("reviewed_stops") or [{}]
    if rc != 0 or stops[0].get("name") != "upgrade-check" or not all(f"/actions/runs/{n}" in stops[0]["why"] for n in (8000, 8001)) or "NOTE upgrade-check: " not in out:
        return [f"a red check and its green second run should deploy with a NOTE upgrade-check naming both runs in the payload: {rc} {stops} {out[-300:]}"]
    return []


def a_dispatch_the_api_does_not_list_yet_is_not_sent_again(tmp):
    problems = []
    r = Rig(tmp / "unlisted")
    r.touch("needs", "yes the run on main's head is red")
    r.touch("gh-unlisted")
    r.run("upgrade-snapshots.yml", r.to, conclusion="failure")
    for step in ("the dispatch", "a run before GitHub lists it", "a run an hour later"):
        rc, out = r.go()
        late = step == "a run an hour later"
        if rc != 0 or "WAIT upgrade-snapshots" not in out or len(r.state()["dispatches"]) != 1 or len(r.open_issues()) != late or r.calls():
            problems.append(f"{step}: want WAIT, one dispatch in all and {int(late)} issue: {rc} {r.state()['dispatches']} {r.open_issues()} {out[-300:]}")
        record = r.tmp / "logs" / "upgrade-check-requests"
        if step != "the dispatch" and record.is_file():
            record.write_text(f"{r.to} {stamp(3700)}\n")
    return problems


def a_check_that_has_not_started_in_an_hour_is_named_once(tmp):
    problems = []
    for status, ago, want in (("queued", 3700, 1), ("pending", 3700, 1), ("queued", 3000, 0), ("in_progress", 3700, 0)):
        r = Rig(tmp / f"late-{status}-{ago}")
        r.run("upgrade-snapshots.yml", r.to, status=status, conclusion=None, ago=ago)
        for _ in range(2):
            rc, out = r.go()
        issues = r.open_issues()
        if rc != 0 or "WAIT upgrade-snapshots running" not in out.splitlines() or r.calls() or r.state()["dispatches"] or len(issues) != want \
                or (want and (issues[0]["labels"] != ["deploy-plan"] or "/actions/runs/8000" not in issues[0]["body"])):
            problems.append(f"a {status} check requested {ago} s ago should be waited for, with {want} deploy-plan issue naming it: {rc} {issues} {out[-300:]}")
    return problems


def the_newest_green_commit_goes_first_when_mains_head_is_not_ready(tmp):
    problems = []
    r = Rig(tmp / "green-first")
    r.deployed(r.to)
    r.run("ci.yml", r.advance("crates/first.rs"))
    green = r.advance("crates/second.rs")
    r.run("ci.yml", green)
    head = r.advance("crates/third.rs")
    r.run("ci.yml", head, status="in_progress", conclusion=None)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or [(c["argv"][2], c["head"]) for c in calls] != [(green, green)] or deployment_states(r)[-1][0] != green:
        problems.append(f"while main's head still runs its checks, the newest commit that is green should be deployed from its own checkout: {rc} {[c['argv'][2][:8] for c in calls]} want {green[:8]} {out[-300:]}")
    r.touch("evidence", "no")
    rc, out = r.go()
    if rc != 0 or f"WAIT CI run 8002 on {head}" not in out or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"with nothing newer than the pilot's release green, the run should wait for main's head: {rc} {out[-300:]}")
    (r.fake / "evidence").unlink()
    r.run("ci.yml", head)
    rc, out = r.go()
    if rc != 0 or [c["argv"][2] for c in r.calls("pilot-rollout.sh")] != [green, head]:
        problems.append(f"once main's head is green it should follow: {rc} {out[-300:]}")
    s = Rig(tmp / "green-needs-snapshots")
    s.deployed(s.to)
    s.run("ci.yml", s.advance("crates/first.rs"))
    s.run("ci.yml", s.advance("crates/second.rs"), status="in_progress", conclusion=None)
    s.touch("needs", "yes a journal path changed")
    rc, out = s.go()
    if s.calls("pilot-rollout.sh"):
        problems.append(f"an older commit that needs an upgrade check of its own should not go first: {rc} {out[-300:]}")
    return problems


def the_images_go_ahead_while_the_checks_run(tmp):
    problems = []
    r = Rig(tmp / "images-ahead", page=True)
    r.touch("evidence", "no")
    r.run("ci.yml", r.to, status="in_progress", conclusion=None)
    for _ in range(2):
        rc, out = r.go()
        if rc != 0 or f"WAIT CI run 8000 on {r.to} is still running; its end starts this workflow again" not in out.splitlines() or r.calls():
            problems.append(f"the run should still wait for CI: {rc} {out[-300:]}")
    pushed = (r.fake / "pushes").read_text().splitlines() if (r.fake / "pushes").exists() else []
    if pushed != [f"{r.to} pilot"]:
        problems.append(f"while CI runs, the images of the commit should be pushed once, so W1 finds them: {pushed}")
    f = Rig(tmp / "images-ahead-fail")
    f.touch("evidence", "no")
    f.touch("push-fails")
    f.run("ci.yml", f.to, status="in_progress", conclusion=None)
    rc, out = f.go()
    if rc != 0 or "192.0.2.77" in out or f.open_issues():
        problems.append(f"images that cannot be pushed ahead are W1's work, no failure, and what the tool said stays on the runner: {rc} {out[-300:]}")
    h = Rig(tmp / "images-hosted")
    h.touch("evidence", "no")
    h.run("ci.yml", h.to, status="in_progress", conclusion=None)
    h.run("pilot-images.yml", h.to, status="in_progress", conclusion=None)
    rc, out = h.go()
    if rc != 0 or (h.fake / "pushes").exists():
        problems.append(f"while a hosted runner builds the images this box should not build them too: {rc} {out[-300:]}")
    (h.fake / "evidence").unlink()
    rc, out = h.go()
    if rc != 0 or f"WAIT the images of {h.to} are still being built by run 8001; its end starts this workflow again" not in out.splitlines() or h.calls():
        problems.append(f"a release whose images are still being built should wait for them, not build them again: {rc} {out[-300:]}")
    for conclusion in ("success", "skipped"):
        e = Rig(tmp / f"images-{conclusion}")
        e.run("pilot-images.yml", e.to, conclusion=conclusion)
        rc, out = e.go()
        if rc != 0 or len(e.calls("pilot-rollout.sh")) != 1 or e.open_issues():
            problems.append(f"images whose build ended {conclusion} should allow the rollout with no fallback notice: {rc} {out[-300:]}")
    p = Rig(tmp / "images-ahead-page", page=True)
    p.touch("auto-said", "AUTO page")
    p.touch("page-evidence", "no")
    p.run("ci.yml", p.to, status="in_progress", conclusion=None)
    rc, out = p.go()
    if rc != 0 or (p.fake / "pushes").exists():
        problems.append(f"a page-only change needs no stack image: {rc} {out[-300:]}")
    return problems


def a_failed_hosted_image_build_names_the_local_fallback_once(tmp):
    problems = []
    for fallback in ("W1", "images-ahead", "page-release.sh"):
        waiting_for_ci = fallback == "images-ahead"
        page = fallback == "page-release.sh"
        r = Rig(tmp / f"images-failed-{fallback}", page=page)
        r.run("pilot-images.yml", r.to, conclusion="failure")
        if page:
            r.touch("auto-said", "AUTO page")
        if waiting_for_ci:
            r.touch("evidence", "no")
            r.run("ci.yml", r.to, status="in_progress", conclusion=None)
        for attempt in range(2 if waiting_for_ci else 1):
            rc, out = r.go()
            url = "https://github.com/owner/repo/actions/runs/8000"
            title = f"deploy-plan: {r.to[:12]} hosted image build failed"
            issues = r.open_issues()
            if (rc != 0 or len(issues) != 1 or issues[0]["title"] != title or issues[0]["labels"] != ["deploy-plan"]
                    or url not in issues[0]["body"] or r.to not in issues[0]["body"]
                    or (attempt == 0 and not any("pilot-images" in line and "failure" in line and url in line and fallback in line
                                                 for line in out.splitlines()))):
                problems.append(f"{fallback} should log the failed hosted run and have one deploy-plan notice: {rc} {issues} {out[-500:]}")
        pushes = r.fake / "pushes"
        if waiting_for_ci:
            if r.calls() or not pushes.exists() or pushes.read_text().splitlines() != [f"{r.to} pilot"]:
                problems.append("a failed hosted build should fall back once while the rollout waits for CI")
        elif [c["tool"] for c in r.calls()] != ["page-release.sh" if page else "pilot-rollout.sh"] or pushes.exists():
            problems.append(f"a failed hosted build should leave the fallback to {fallback} when CI is ready")
    return problems


def the_heads_own_check_is_waited_for_when_older_evidence_covers_it(tmp):
    r = Rig(tmp / "own-run")
    r.run("upgrade-snapshots.yml", r.to, status="in_progress", conclusion=None)
    rc, out = r.go()
    if rc != 0 or "WAIT upgrade-snapshots running" not in out.splitlines() or r.calls() or r.posted() or r.state()["dispatches"]:
        return [f"a check still running on main's head could end red during the rollout, so nothing deploys before it ends: {rc} {out[-300:]}"]
    ended(r, "success")
    rc, out = r.go()
    return [] if rc == 0 and len(r.calls("pilot-rollout.sh")) == 1 else [f"once the head's own check ended green the deploy should go on: {rc} {out[-300:]}"]


def evidence_pending_or_failed(tmp):
    problems = []
    for name, setup, want_rc, want in (
            ("none", lambda r: None, 0, "WAIT no CI run on main has started"),
            ("running", lambda r: r.run("ci.yml", r.to, status="in_progress", conclusion=None), 0, "WAIT CI run 8000 on"),
            ("failed", lambda r: r.run("ci.yml", r.to, conclusion="failure"), 1, "ended failure"),
            ("green-but-no", lambda r: r.run("ci.yml", r.to), 1, "the evidence gate says no"),
            ("nightly-running", lambda r: r.run("ci.yml", r.to, status="in_progress", conclusion=None, event="schedule"), 0, "WAIT no CI run on main has started"),
            ("pull-request-only", lambda r: r.run("ci.yml", r.to, conclusion="failure", event="pull_request"), 0, "WAIT no CI run on main has started")):
        n = Rig(tmp / f"evidence-{name}")
        n.touch("evidence", "no")
        setup(n)
        rc, out = n.go()
        if rc != want_rc or want not in out or n.calls() or n.posted() or n.open_issues():
            problems.append(f"{name}: evidence not yes should end {want_rc} with '{want}', no deploy and no halt: {rc} {out[-300:]}")
        if [c for c in n.lines("evidence-calls.jsonl") if len(c) == 1] != [[n.to]]:
            problems.append(f"{name}: the evidence gate should be asked about main's head: {n.lines('evidence-calls.jsonl')}")
    return problems + nightly_runs_do_not_choose_a_release(tmp)


def nightly_runs_do_not_choose_a_release(tmp):
    problems = []
    for where in ("older", "head"):
        r = Rig(tmp / f"nightly-{where}")
        r.deployed(r.to)
        ready = r.advance("crates/ready.rs")
        other = r.advance("crates/other.rs")
        head = r.advance("crates/head.rs")
        r.run("ci.yml", ready, event="workflow_dispatch")
        r.run("ci.yml", other if where == "older" else head, event="schedule")
        rc, out = r.go()
        calls = [c["argv"][2] for c in r.calls("pilot-rollout.sh")]
        if rc != 0 or calls != [ready]:
            problems.append(f"a green nightly on {where} must leave the newest green release run in charge: exit {rc}, deployed {calls}, want {[ready]} {out[-300:]}")
    return problems


def the_gate_is_given_the_pilots_release(tmp):
    r = Rig(tmp / "gate-release")
    rc, out = r.go()
    given = r.tmp / "fake" / "gate-release"
    if rc != 0 or not given.is_file() or given.read_text() != r.release:
        return [f"the evidence gate should be asked with FBX_PILOT_RELEASE, the release the pilot runs, {r.release}: {rc} {given.read_text() if given.is_file() else 'not asked'} {out[-300:]}"]
    return []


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
    if r.lines("auto-input-calls.jsonl") != [[r.release, r.to, c["argv"][3], "--registry"]]:
        problems.append(f"auto_input.py should be called once with the release, main's head, the out file and --registry: {r.lines('auto-input-calls.jsonl')}")
    deps = deployment_states(r)
    if len(deps) != 1 or deps[0][0] != r.to or deps[0][1] != ["in_progress", "success"] or deps[0][2][-1] != f"stack {c['argv'][0]}":
        problems.append(f"the deploy should record one deployment of main's head, in progress then success with the rollout id: {deps}")
    d = r.state()["deployments"][0] if r.state()["deployments"] else {}
    if d.get("payload", {}).get("rollout") != c["argv"][0]:
        problems.append(f"the deployment's payload should name the rollout id: {d}")
    if r.open_issues() or not (r.tmp / "logs" / f"{c['argv'][0]}.log").exists():
        problems.append("a green rollout should open no issue and keep its log on the runner")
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
    r.touch("pilot-rollout-out", "PASS U1: ok\nFAIL secretvalue: x\nSTOP hunter2-token: exit 1\nSKIP U6: W8 has ended\nPASS all: rollout done\n")
    rc, out = r.go()
    if rc != 0 or "secretvalue" in out or "hunter2" in out or not {"U1 PASS", "U6 SKIP", "all PASS"} <= set(out.splitlines()):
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
    live_page = r.to
    r.advance()
    rc, out = r.go()
    stacks = r.calls("pilot-rollout.sh")
    if rc != 0 or len(stacks) != 1 or stacks[0]["release"] != r.release or stacks[0]["input"]["from"] != r.release:
        problems.append(f"after a page deploy the next stack deploy should start from the last stack release, whose images the host runs: {rc} {stacks} {out[-300:]}")
    inputs = r.lines("auto-input-calls.jsonl")
    if len(inputs) != 2 or "--page-live" in inputs[0] or "--page-live" not in inputs[1]:
        problems.append(f"the stack deploy after a live page release should tell auto_input.py --page-live, and only then: {inputs}")
    if len(inputs) != 2 or any("--registry" not in args for args in inputs) or len(stacks) != 1 or stacks[0]["front_release"] != live_page:
        problems.append(f"auto-deploy should enable registry checks and pass the live page commit to the stack rollout: {inputs} {stacks}")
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
    r.run("ci.yml", r.to, event="push", jobs=sorted(set(classes["full"]) | {"changes", "docs", "ci-gate"}))
    r.run("upgrade-snapshots.yml", r.to, event="workflow_dispatch", jobs=["upgrade-snapshots"])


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


def integration_sign_up_setting_deploys_with_one_note(tmp):
    settings = "deploy/aws/pilot-settings.json"
    current = json.loads((ROOT / settings).read_text())["sign_up"]
    target = "invited" if current == "open" else "open"

    def change_sign_up(seed):
        path = seed / settings
        path.write_text(json.dumps({**json.loads(path.read_text()), "sign_up": target}) + "\n")

    r = Rig(tmp / "integration-sign-up", real=True, real_change=change_sign_up)
    evidenced(r)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 1 or calls[0]["argv"][2] != r.to or r.open_issues():
        return [f"a sign-up setting change should deploy its commit once with no issue: exit {rc} {out[-450:]}"]
    problems = []
    spec = calls[0]["input"]
    if spec.get("sign_up") != target or "sign_up_kept" in spec:
        problems.append(f"the rollout input should set sign_up to {target} without a keep flag: got {spec.get('sign_up')!r}, sign_up_kept={spec.get('sign_up_kept')!r}")
    notes = [ln for ln in out.splitlines() if ln.startswith("NOTE ")]
    if "AUTO stack" not in out.splitlines() or len(notes) != 1 or not notes[0].startswith("NOTE sign-up: "):
        problems.append(f"the sign-up change should answer AUTO stack with one sign-up NOTE: {notes!r}")
    if [d[1] for d in deployment_states(r)][-1:] != [["in_progress", "success"]]:
        problems.append(f"the sign-up release should end recorded as success: {deployment_states(r)}")
    return problems


def a_merge_during_a_rollout_does_not_stop_it_at_w8(tmp):
    problems = []
    for conclusion in ("failure", "cancelled", "success"):
        r = Rig(tmp / f"merge-during-{conclusion}", real=True)
        evidenced(r)
        r.put(".gitignore", (r.seed / ".gitignore").read_text() + "target-docs-only-merge\n")
        r.g(r.seed, "add", "-A")
        r.g(r.seed, "commit", "-q", "-m", "a twin of the commit being rolled out")
        r.touch("merge-during-rollout.json", json.dumps({
            "seed": str(r.seed), "jobs": [{"id": 990000, "name": "upgrade-snapshots", "conclusion": conclusion, "runner_id": 5, "runner_name": "hosted", "steps": []}],
            "run": {"id": 9900, "workflow": "upgrade-snapshots.yml", "head_sha": r.g(r.seed, "rev-parse", "HEAD"), "status": "completed", "conclusion": conclusion, "event": "push",
                    "run_attempt": 1, "created_at": stamp(), "updated_at": stamp()}}))
        rc, out = r.go()
        if rc != 0 or "W8 PASS" not in out.splitlines() or [d[1] for d in deployment_states(r)][-1:] != [["in_progress", "success"]] or r.open_issues():
            kept = "".join(p.read_text()[-500:] for p in (r.tmp / "logs").glob("auto-*[0-9a-f].log"))
            problems.append(f"a docs-only merge whose check ends {conclusion} during a rollout with its own green evidence should not stop W8 or open a halt: {rc} {[i['title'] for i in r.open_issues()]} {kept}")
    return problems


def integration_reviewed_stop_deploys_with_notes(tmp):
    missing = real_missing()
    if missing:
        print(f"integration_reviewed_stop_deploys_with_notes could not run: {', '.join(missing)} not in this tree")
        return [f"could not run: {', '.join(missing)} not in this tree; this case needs the evidence and input slices merged"]
    r = Rig(tmp / "integration-reviewed", real=True, real_change=unit_and_chrony)
    evidenced(r)
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 1 or calls[0]["argv"][2] != r.to or calls[0]["input"]["from"] != r.release or r.open_issues():
        return [f"the real auto_input.py should answer AUTO stack with notes for a unit and chrony change, deploy and open no issue: {rc} {[c['argv'] for c in calls]} {out[-600:]}"]
    problems = []
    if "AUTO stack" not in out.splitlines():
        problems.append(f"the run should print AUTO stack: {out[-300:]}")
    dep = r.state()["deployments"][-1] if r.state()["deployments"] else {}
    desc = dep.get("description", "")
    payload = dep.get("payload", {})
    rid = calls[0]["argv"][0]
    stops = {s.get("name"): s.get("why") for s in payload.get("reviewed_stops") or []}
    if not isinstance(desc, str) or len(desc) > 140 or not desc.startswith(f"stack rollout {rid}") or "(2 reviewed stops)" not in desc or "NOTE" in desc:
        problems.append(f"the deployment description should hold the kind, rollout id and reviewed-stop count within 140 characters: {desc!r}")
    for name in ("stack-unit", "chrony"):
        note = next((ln for ln in out.splitlines() if ln.startswith(f"NOTE {name}: ")), None)
        if note is None:
            problems.append(f"the run log should carry the NOTE line for {name}: {out[-300:]}")
        elif stops.get(name) != note[len(f"NOTE {name}: "):]:
            problems.append(f"the deployment payload reviewed_stops should carry the full why for {name}: {stops.get(name)!r} {note!r}")
    kept = r.tmp / "logs" / f"{calls[0]['argv'][0]}.input.json"
    checked = subprocess.run([sys.executable, "-I", str(r.checkout / "deploy" / "aws" / "rollout" / "tasks.py"), str(kept), r.to], capture_output=True, text=True, cwd=r.checkout)
    if checked.returncode != 0:
        problems.append(f"the noted input should pass the real tasks.py: {checked.stdout}{checked.stderr}")
    return problems



def expression(text, ctx):
    py = " ".join(text.split()).replace("&&", " and ").replace("||", " or ")
    py = re.sub(r"contains\(fromJSON\('(\[[^']*\])'\), (github(?:\.[a-z_]+)+)\)", lambda m: f"({m.group(2)} in {m.group(1)})", py)
    py = re.sub(r"\b(?:github(?:\.[a-z_]+)+|vars\.[A-Z_]+)", lambda m: f"ctx[{m.group(0)!r}]", py)
    return eval(py, {"__builtins__": {}}, {"ctx": ctx})


def workflow_run(event, conclusion="success", branch="main", repo="owner/repo"):
    return {"github.ref": "refs/heads/main", "github.event_name": "workflow_run", "github.repository": "owner/repo",
            "github.event.workflow_run.conclusion": conclusion, "github.event.workflow_run.head_branch": branch,
            "github.event.workflow_run.head_repository.full_name": repo, "github.event.workflow_run.event": event}


def workflow_reads_only_main(tmp):
    problems = []
    w = yaml.safe_load(WORKFLOW.read_text())
    on = w.get("on", w.get(True))
    if set(on) != {"push", "workflow_run", "schedule", "workflow_dispatch"} or on.get("push") != {"branches": ["main"]}:
        problems.append(f"deploy-pilot.yml should run only on a push to main, which sends the images ahead, workflow_run, schedule and workflow_dispatch: {on}")
    run = on.get("workflow_run") or {}
    if run.get("workflows") != ["ci", "upgrade-snapshots", "pilot-images"] or run.get("types") != ["completed"] or run.get("branches") != ["main"] or set(run) != {"workflows", "types", "branches"}:
        problems.append(f"workflow_run should follow ci, upgrade-snapshots and pilot-images completing on main: {run}")
    if on.get("schedule") != [{"cron": "*/15 * * * *"}]:
        problems.append(f"a 15-minute schedule should compare main with the pilot even when an event is lost: {on.get('schedule')}")
    wd = on.get("workflow_dispatch")
    if wd not in (None, {}) or "inputs" in (wd or {}):
        problems.append(f"a dispatch should take no inputs: {wd}")
    if w.get("permissions") != {}:
        problems.append(f"top permissions should be empty: {w.get('permissions')}")
    jobs = w.get("jobs") or {}
    if list(jobs) != ["deploy", "hosted"]:
        return problems + [f"two jobs, deploy and hosted: {list(jobs)}"]
    j, h = jobs["deploy"], jobs["hosted"]
    if h.get("runs-on") != "ubuntu-24.04" or any(h.get(k) != j.get(k) for k in ("environment", "concurrency")) or h.get("permissions") != {**(j.get("permissions") or {}), "id-token": "write"}:
        problems.append(f"the hosted job should share the home job's environment, queue and permissions, with an identity token on top: {h.get('runs-on')} {h.get('environment')} {h.get('concurrency')} {h.get('permissions')}")
    if [s.get("run") for s in h.get("steps") or []] != [None, "deploy/aws/release-runner.sh run"] or h["steps"][0] != j["steps"][0] or h.get("timeout-minutes", 99) >= 60:
        problems.append(f"the hosted job should check out as the home job does, run the release runner alone and end before the role's hour: {h.get('steps')} {h.get('timeout-minutes')}")
    if j.get("runs-on") != "fbx-deploy" or j.get("environment") != {"name": "pilot", "deployment": False} \
            or j.get("concurrency") != {"group": "deploy-pilot", "cancel-in-progress": False}:
        problems.append(f"the job should run on fbx-deploy alone, in environment pilot without an automatic deployment, one at a time: {j.get('runs-on')} {j.get('environment')} {j.get('concurrency')}")
    if j.get("permissions") != {"actions": "write", "checks": "read", "contents": "read", "deployments": "write", "issues": "write"}:
        problems.append(f"the job should hold only actions write, checks read, contents read, deployments write and issues write: {j.get('permissions')}")
    steps = j.get("steps") or []
    if len(steps) != 3 or not PIN.fullmatch(str(steps[0].get("uses"))) or steps[0].get("with", {}).get("ref") != "refs/heads/main" or steps[0].get("with", {}).get("fetch-depth") != 0 \
            or steps[1].get("run") != "deploy/aws/auto-deploy.sh" or "FBX_DEPLOY_ACCEPT" in steps[1].get("env", {}):
        problems.append(f"the job should check out main with its whole history by a pinned action and run deploy/aws/auto-deploy.sh with no accept input: {steps}")
    if len(steps) != 3 or steps[2].get("run") != "deploy/aws/pilot-feedback-watch.sh" or steps[2].get("if") != "${{ !cancelled() }}" or "env" in steps[2]:
        problems.append(f"the feedback watch should be the last step, so it can stop no deploy, run after a failed one too and hold no GitHub token: {steps[2:]}")
    for step in steps:
        if "${{" in str(step.get("run", "")):
            problems.append(f"a run line takes an expression, which a dispatch input could inject into: {step}")
    cond = str(j.get("if", ""))
    cases = [
        ("ci green on a push to main", workflow_run("push"), True),
        ("ci's nightly run green on main", workflow_run("schedule"), False),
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
        ("a push to main", {"github.ref": "refs/heads/main", "github.event_name": "push"}, True),
        ("a push to another branch", {"github.ref": "refs/heads/feature", "github.event_name": "push"}, False),
        ("a dispatch on main", {"github.ref": "refs/heads/main", "github.event_name": "workflow_dispatch"}, True),
        ("a dispatch on another branch", {"github.ref": "refs/heads/feature", "github.event_name": "workflow_dispatch"}, False),
        ("a schedule read from another ref", {"github.ref": "refs/heads/feature", "github.event_name": "schedule"}, False),
    ]
    for what, ctx, want in cases:
        for switch in ("", "hosted"):
            given = {**{k: "" for k in workflow_run("push")}, **ctx, "vars.FBX_RELEASE_RUNNER": switch}
            try:
                got = expression(cond, given), expression(str(h.get("if", "")), given)
            except Exception as e:
                problems.append(f"a job's if could not be read: {e!r}: {cond}")
                break
            if got != (want and not switch, want and bool(switch)):
                problems.append(f"{what}, with FBX_RELEASE_RUNNER {switch!r}: the home and the hosted job's if give {got}; want exactly the switched one to run: {want}")
    ci = yaml.safe_load(CI.read_text())
    ci_on = ci.get("on", ci.get(True))
    if ci.get("concurrency") != {"group": "ci-${{ github.event_name }}-${{ github.ref }}", "cancel-in-progress": "${{ github.event_name == 'pull_request' }}"}:
        problems.append(f"ci.yml should cancel only superseded pull request runs, so main's push runs queue and the newest pending one replaces the rest: {ci.get('concurrency')}")
    if ci_on.get("push") != {"branches": ["main"]} or "pull_request" not in ci_on:
        problems.append(f"ci.yml should still run on pull requests and on a push to main: {ci_on}")
    return problems


def the_workflow_has_no_accept_input(tmp):
    problems = []
    w = yaml.safe_load(WORKFLOW.read_text())
    on = w.get("on", w.get(True))
    wd = on.get("workflow_dispatch")
    if wd not in (None, {}) or "inputs" in (wd or {}):
        problems.append(f"deploy-pilot.yml should take no workflow_dispatch inputs: {wd}")
    for job_id, job in (w.get("jobs") or {}).items():
        for step in (job.get("steps") or []) if isinstance(job, dict) else []:
            if isinstance(step, dict) and any("accept" in str(k).lower() for k in (step.get("env") or {})):
                problems.append(f"deploy-pilot.yml job {job_id} should pass no accept env: {step}")
    return problems


CASES = (halt_in_force, nothing_to_deploy, a_finding_after_a_release_opens_one_issue_and_holds_nothing, the_older_release_is_read_just_before_a_newer_rollout_begins, an_unread_late_reading_is_noted_on_the_third_in_a_row,
         an_old_snapshot_failure_that_recovered_is_noted_and_deploys_go_on, no_late_check_once_a_newer_rollout_began, release_from_every_page, not_an_ancestor, snapshots_needed, evidence_pending_or_failed,
         a_failed_upgrade_check_is_tried_once_more_then_named, a_push_run_from_another_release_is_dispatched_again,
         the_heads_own_check_is_waited_for_when_older_evidence_covers_it, a_red_first_run_and_a_green_second_one_leave_a_note,
         a_dispatch_the_api_does_not_list_yet_is_not_sent_again, a_check_that_has_not_started_in_an_hour_is_named_once,
         the_newest_green_commit_goes_first_when_mains_head_is_not_ready, the_images_go_ahead_while_the_checks_run,
         a_failed_hosted_image_build_names_the_local_fallback_once, a_merge_during_a_rollout_does_not_stop_it_at_w8,
         a_reviewed_stop_deploys_with_no_dispatch_and_no_issue, a_reviewed_stop_description_fits_the_deployment_api,
         every_reviewed_stop_note_survives_in_the_deployment_payload,
         a_blocking_stop_opens_one_plan_issue_per_head,
         a_plan_after_an_input_error_on_the_same_head_opens_its_own_issue,
         a_plan_issue_that_cannot_be_opened_fails_the_run_and_launches_nothing,
         a_plan_issue_does_not_stop_a_later_head, an_old_plan_halt_issue_does_not_stop_a_run, the_runner_closes_no_issue,
         a_classifier_error_opens_a_plan_issue_not_a_halt, a_failed_rollout_still_opens_a_halt_that_blocks,
         a_declined_rollout_opens_no_halt_and_the_next_run_retries, three_declines_in_a_row_open_one_notice_and_still_retry,
         a_failure_after_the_play_still_opens_a_blocking_halt, a_live_stack_with_a_failed_smoke_is_the_next_releases_base, a_writer_stop_finding_names_the_deploy_issue, a_tooling_release_records_itself_and_touches_no_host, a_rollout_script_older_than_the_close_is_closed_by_the_runner_after_w8,
         a_decline_does_not_become_the_pilots_release, a_decline_keeps_a_person_resolved_failure_resolved,
         a_head_that_keeps_declining_backs_off, a_real_rollout_declined_at_w1_is_retried_by_the_next_run,
         the_gate_is_given_the_pilots_release, stack_success, stack_failure, step_lines_only_for_real_steps, page_path, unresolved_deployments_block,
         page_state_after_a_resolved_failure, refusals_fail_hard, bootstrap_needs_the_host,
         workflow_reads_only_main, the_workflow_has_no_accept_input,
         integration_with_the_real_interfaces, integration_reviewed_stop_deploys_with_notes, integration_sign_up_setting_deploys_with_one_note)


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
    print(f"PASS: deploy/aws/auto-deploy.sh stops quietly on an open deploy-halt issue and ignores legacy plan halts; "
          f"halts on a newest deployment left failed, errored or in progress with no halt issue for its rollout, and goes on once a person closed it; asks once for the late reading of the last stack rollout and notes a restart, a failed snapshot or the third unread answer in a row in one issue that is no halt, never holding a release for it; finds the stack release across pages and never falls back once deployments exist; "
          f"refuses a release main never held; deploys the newest green commit when main's head is not ready, prints WAIT for pending evidence and a running or newly started snapshot run while it sends the images ahead, ends 1 with no halt on failed CI evidence, starts one second upgrade check after a red one and names a second red one in a deploy-plan issue, never deploying, notes a red then green one in the payload, names a check not started in an hour, and is not stopped at W8 by a later merge's check; "
          f"logs a failed hosted image build before local fallback and opens one deploy-plan notice for the commit; "
          f"deploys a reviewed stop with NOTE lines in the run log and payload and no issue and a kind/id/count deployment description, opens one deploy-plan issue per head and kind for a blocking stop or classifier error, fails the run without launching when a plan issue cannot be opened, never stops on an open deploy-plan issue and closes no issue; deploys the stack or the page from a clean checkout, records each deployment in progress, then success or failure; "
          f"records a rollout that declined before the play and dropped its own lock as inactive with no halt and retries it, opening or updating one non-blocking deploy-plan notice after three declines in a row of a head; a failed W8 still halts; "
          f"after W8 passes and the lock drops, records the live stack for the next release and opens a non-blocking notice while the failed smoke still fails its run; "
          f"keeps the full log on the runner and only scrubbed step lines in the Actions log; a failure, a breach or a log that could not be written opens a halt with the rollout id, the step, a reason code, the run link and the log path and nothing more; "
          f"deploy-pilot.yml runs only for main with no accept input; and unit, chrony and sign-up setting changes deploy with notes through the real auto_input.py and needs-snapshots ({len(CASES)} case families)")


if __name__ == "__main__":
    main()
