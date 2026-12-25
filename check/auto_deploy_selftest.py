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
TOOLS = ["bash", "cp", "cut", "date", "dirname", "env", "git", "grep", "head", "mkdir", "mktemp", "paste", "python3", "rm", "sed", "sleep", "tail", "tee", "tr"]
IDENT = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid",
         "GIT_CONFIG_COUNT": "2", "GIT_CONFIG_KEY_0": "gc.auto", "GIT_CONFIG_VALUE_0": "0", "GIT_CONFIG_KEY_1": "maintenance.auto", "GIT_CONFIG_VALUE_1": "false"}

FAKE_GH = """#!{python} -I
import json, os, re, sys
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
    if state not in ("open", "closed", "all") or not o.get("json") or not set(fields) <= {{"number", "title", "body", "labels"}}:
        die("invalid --state or --json")
    rows = [i for i in st["issues"] if ("label" not in o or o["label"] in i["labels"]) and state in ("all", i["state"])]
    save()
    print(json.dumps([{{f: i[f] for f in fields}} for i in rows][: int(o.get("limit", "30"))]))
elif args[:2] == ["issue", "create"]:
    pos, o = flags(args[2:], {{"--label": "label", "-l": "label", "--title": "title", "-t": "title", "--body-file": "body", "-F": "body"}}, 0)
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
        found[0]["comments"].append(o["comment"])
    save()
elif args[:2] == ["workflow", "run"]:
    pos, o = flags(args[2:], {{"--ref": "ref", "-r": "ref"}}, 1)
    if pos != ["upgrade-snapshots.yml"]:
        die(f"could not find any workflows named {{pos}}")
    st["dispatches"].append({{"workflow": pos[0], "ref": o.get("ref")}})
    st["runs"].append({{"id": 7000 + len(st["runs"]), "head_sha": st["main"], "status": "queued", "conclusion": None, "event": "workflow_dispatch"}})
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
    if method == "GET" and parts == ["deployments"] and q == {{"environment": "pilot", "per_page": "100"}}:
        save()
        print(json.dumps([{{k: v for k, v in d.items() if k != "statuses"}} for d in reversed(st["deployments"])]))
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
    elif method == "GET" and parts == ["actions", "workflows", "upgrade-snapshots.yml", "runs"] and set(q) == {{"head_sha", "per_page"}}:
        rows = [r for r in st["runs"] if r["head_sha"] == q["head_sha"]]
        save()
        print(json.dumps({{"total_count": len(rows), "workflow_runs": rows}}))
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
sha = re.compile(r"[0-9a-f]{40}")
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
sha = re.compile(r"[0-9a-f]{40}")
if not (len(args) in (3, 5) and sha.fullmatch(args[0]) and sha.fullmatch(args[1]) and (len(args) == 3 or (args[3] == "--accept" and args[4]))):
    print("usage: auto_input.py <from-commit> <to-commit> <out-file> [--accept <names>]", file=sys.stderr)
    sys.exit(2)
Path(args[2]).write_text(json.dumps({"from": args[0], "expected_changed_tasks": [], "expected_migrations": {"journal": [], "identity": []},
                                     "expected_new_settings": [], "expected_changed_files": [], "new_routes": []}))
said = fake / "auto-said"
print(said.read_text().strip() if said.exists() else "AUTO stack")
sys.exit(int((fake / "auto-rc").read_text()) if (fake / "auto-rc").exists() else 0)
"""

WRAPPER = '#!/usr/bin/env bash\nexec python3 -I "$(dirname "$0")/standin.py" {name} "$@"\n'


class Rig:
    def __init__(self, tmp, page=False):
        self.tmp = tmp
        self.fake = tmp / "fake"
        self.bin = tmp / "bin"
        for d in (self.fake, self.bin, tmp / "config", tmp / "runner", tmp / "home"):
            d.mkdir(parents=True)
        (self.bin / "gh").write_text(FAKE_GH.format(python=sys.executable))
        (self.bin / "gh").chmod(0o755)
        self.origin = tmp / "origin.git"
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", str(self.origin)], check=True)
        self.seed = tmp / "seed"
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
        subprocess.run(["git", "clone", "-q", str(self.origin), str(self.checkout)], check=True, env={**os.environ, **IDENT})
        self.save({"issues": [], "deployments": [], "runs": [], "dispatches": [], "calls": [], "main": self.to})

    def g(self, where, *args):
        return subprocess.run(["git", "-C", str(where), *args], capture_output=True, text=True, check=True, env={**os.environ, **IDENT}).stdout.strip()

    def put(self, rel, text):
        p = self.seed / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)

    def commit(self, message):
        self.g(self.seed, "add", "-A")
        self.g(self.seed, "commit", "-q", "-m", message)
        self.g(self.seed, "push", "-q", "origin", "HEAD:main")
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

    def deployed(self, sha, kind="stack", states=("in_progress", "success"), rollout="auto-earlier"):
        st = self.state()
        d = {"id": 500 + len(st["deployments"]), "sha": sha, "ref": sha, "environment": "pilot", "task": "deploy", "description": f"rollout {rollout}",
             "payload": {"rollout": rollout}, "statuses": []}
        for s in states:
            d["statuses"].append({"state": s, "description": (f"{kind} {rollout}" if s == "success" else f"running {rollout}"), "environment": "pilot"})
        st["deployments"].append(d)
        self.save(st)

    def issue(self, title, state="open"):
        st = self.state()
        st["issues"].append({"number": len(st["issues"]) + 1, "title": title, "body": "", "labels": ["deploy-halt"], "state": state, "comments": []})
        self.save(st)

    def touch(self, name, text=""):
        (self.fake / name).write_text(text)

    def env(self, extra=None, path=None):
        env = {k: v for k, v in os.environ.items() if k not in ("AWS_PROFILE", "GH_TOKEN", "GITHUB_TOKEN", "FBX_DEPLOY_ACCEPT", "FBX_PILOT_RELEASE")}
        env.update(IDENT)
        env.update({"PATH": path or f"{self.bin}:{os.environ['PATH']}", "FAKE": str(self.fake), "FBX_PILOT_CONFIG": str(self.tmp / "config"),
                    "FBX_DEPLOY_LOGS": str(self.tmp / "logs"), "FBX_DEPLOY_WAIT_EVERY": "1", "RUNNER_TEMP": str(self.tmp / "runner"),
                    "HOME": str(self.tmp / "home"), "GITHUB_SERVER_URL": "https://github.com", "GITHUB_REPOSITORY": "owner/repo",
                    "GITHUB_RUN_ID": "4242", "SSH_AUTH_SOCK": str(self.tmp / "agent.sock")})
        env.update(extra or {})
        return env

    def go(self, extra=None, path=None, args=()):
        r = subprocess.run(["bash", str(self.checkout / "deploy" / "aws" / "auto-deploy.sh"), *args], env=self.env(extra, path),
                           capture_output=True, text=True, timeout=120, check=False, cwd=self.checkout)
        return r.returncode, r.stdout + r.stderr

    def calls(self, tool=None):
        p = self.fake / "calls.jsonl"
        rows = [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []
        return [c for c in rows if tool is None or c["tool"] == tool]

    def lines(self, name):
        p = self.fake / name
        return [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []

    def open_issues(self):
        return [i for i in self.state()["issues"] if i["state"] == "open"]

    def posted(self):
        return [c for c in self.state()["calls"] if c[:1] == ["api"] and "POST" in c]


def deployment_states(rig):
    return [(d["sha"], [s["state"] for s in d["statuses"]], [s.get("description") for s in d["statuses"]]) for d in rig.state()["deployments"]]


def halt_in_force(tmp):
    problems = []
    r = Rig(tmp / "halt")
    r.issue("deploy-halt (failed): stack rollout auto-x exited 1")
    rc, out = r.go()
    if rc != 0 or "deploy-halt issue #1" not in out or r.calls() or r.posted() or r.lines("evidence-calls.jsonl") or r.lines("auto-input-calls.jsonl"):
        problems.append(f"an open deploy-halt issue should stop the run quietly before any evidence, input or deploy: {rc} {out[-300:]}")
    r.issue("deploy-halt (plan): abc needs a person to accept its stops")
    rc, out = r.go({"FBX_DEPLOY_ACCEPT": "tasks:sshd"})
    if rc != 0 or r.calls() or r.posted():
        problems.append(f"accept should not clear a halt that a failed rollout opened: {rc} {out[-300:]}")
    p = Rig(tmp / "halt-plan")
    p.issue("deploy-halt (plan): abc needs a person to accept its stops")
    rc, out = p.go()
    if rc != 0 or "accept" not in out or p.calls() or p.posted():
        problems.append(f"a plan halt with no accept should stop the run quietly: {rc} {out[-300:]}")
    rc, out = p.go({"FBX_DEPLOY_ACCEPT": "tasks:sshd,migration:V30"})
    inputs = p.lines("auto-input-calls.jsonl")
    if rc != 0 or len(p.calls("pilot-rollout.sh")) != 1 or not inputs or inputs[-1][3:] != ["--accept", "tasks:sshd,migration:V30"]:
        problems.append(f"a dispatch with accept should pass it to auto_input.py and deploy while the plan halt is open: {rc} {inputs} {out[-300:]}")
    if p.open_issues() or not p.state()["issues"][0]["comments"]:
        problems.append(f"a successful accepted deploy should close the plan halt with a comment: {p.state()['issues']}")
    closed = Rig(tmp / "halt-closed")
    closed.issue("deploy-halt (failed): an old one", state="closed")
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
    if rc != 0 or st["dispatches"] != [{"workflow": "upgrade-snapshots.yml", "ref": "main"}] or r.calls() or r.lines("auto-input-calls.jsonl"):
        problems.append(f"needed snapshot evidence with no run on main's head should start upgrade-snapshots on main once and stop: {rc} {st['dispatches']} {out[-300:]}")
    if r.lines("evidence-calls.jsonl")[:1] != [["needs-snapshots", r.release, r.to]]:
        problems.append(f"needs-snapshots should be asked from the release to main's head: {r.lines('evidence-calls.jsonl')}")
    rc, out = r.go()
    if rc != 0 or len(r.state()["dispatches"]) != 1 or "queued or running" not in out or r.calls():
        problems.append(f"a second run while the snapshot run is queued should not start another: {rc} {r.state()['dispatches']} {out[-300:]}")
    st = r.state()
    st["runs"][0].update({"status": "completed", "conclusion": "success"})
    r.save(st)
    rc, out = r.go()
    if rc != 0 or len(r.state()["dispatches"]) != 1 or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"once the snapshot run on main's head succeeded the deploy should go on: {rc} {out[-300:]}")
    f = Rig(tmp / "snapshots-failed")
    f.touch("needs", "yes Cargo.lock changed")
    st = f.state()
    st["runs"].append({"id": 8100, "head_sha": f.to, "status": "completed", "conclusion": "failure", "event": "workflow_dispatch"})
    f.save(st)
    rc, out = f.go()
    titles = [i["title"] for i in f.open_issues()]
    if rc != 1 or f.state()["dispatches"] or f.calls() or len(titles) != 1 or not titles[0].startswith("deploy-halt (snapshots)"):
        problems.append(f"a failed snapshot run on main's head should open a deploy-halt issue and never start another by itself: {rc} {titles} {out[-300:]}")
    n = Rig(tmp / "no-evidence")
    n.touch("evidence", "no")
    rc, out = n.go()
    if rc != 0 or "no CI evidence" not in out or n.calls() or n.lines("auto-input-calls.jsonl") or n.posted():
        problems.append(f"no CI evidence for main's head yet should end quietly and deploy nothing: {rc} {out[-300:]}")
    if [c for c in n.lines("evidence-calls.jsonl") if len(c) == 1] != [[n.to]]:
        problems.append(f"the evidence gate should be asked about main's head: {n.lines('evidence-calls.jsonl')}")
    return problems


def plan_needed(tmp):
    problems = []
    r = Rig(tmp / "plan")
    r.touch("auto-said", "PLAN tasks:sshd; migration:V30 edited")
    r.touch("auto-rc", "3")
    rc, out = r.go()
    issues = r.open_issues()
    if rc != 1 or r.calls() or r.posted() or len(issues) != 1:
        problems.append(f"a PLAN answer should stop with exit 1, one issue and no deploy: {rc} {len(issues)} {out[-300:]}")
    else:
        i = issues[0]
        if not i["title"].startswith("deploy-halt (plan):") or i["labels"] != ["deploy-halt"] or "tasks:sshd; migration:V30 edited" not in i["body"] \
                or "gh workflow run deploy-pilot.yml --ref main -f accept='tasks:sshd,migration:V30 edited'" not in i["body"]:
            problems.append(f"the plan halt should quote the stops and the one command that clears them: {i}")
    e = Rig(tmp / "input-error")
    e.touch("auto-said", "the input builder broke at 10.20.30.40 for account 688090942172")
    e.touch("auto-rc", "2")
    rc, out = e.go()
    issues = e.open_issues()
    if rc != 1 or e.calls() or len(issues) != 1 or not issues[0]["title"].startswith("deploy-halt (input)"):
        problems.append(f"an input builder error should open one deploy-halt issue and deploy nothing: {rc} {out[-300:]}")
    elif "10.20.30.40" in issues[0]["body"] or "688090942172" in issues[0]["body"]:
        problems.append(f"the input halt quotes an address or an account number: {issues[0]['body']}")
    return problems


def stack_success(tmp):
    problems = []
    r = Rig(tmp / "stack")
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 1 or "PASS" not in out:
        return [f"a green stack rollout should end 0 after one rollout call: {rc} {len(calls)} {out[-400:]}"]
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
    rc, out = r.go()
    if rc != 0 or "nothing to deploy" not in out or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"the next run should find main's head deployed: {rc} {out[-300:]}")
    nxt = r.advance()
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 0 or len(calls) != 2 or calls[1]["release"] != r.state()["deployments"][0]["sha"] or calls[1]["argv"][2] != nxt:
        problems.append(f"the next merge should deploy from the last successful deployment, not the pointer file: {rc} {calls[-1:]} {out[-300:]}")
    idles = r.calls("pilot-rollout.sh idle")
    if not idles or idles[0]["argv"] != [r.calls("pilot-rollout.sh")[0]["argv"][0], "idle"] or idles[0]["profile"] != "fbx-pilot" or idles[0]["agent"]:
        problems.append(f"the run should ask pilot-rollout.sh '<its rollout id> idle' first, as fbx-pilot and with no agent: {idles}")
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


def stack_failure(tmp):
    problems = []
    r = Rig(tmp / "failure")
    r.touch("pilot-rollout-out", "PASS U1: ok\nFAIL W8: these AWS credentials are account 688090942172 at 10.1.2.3, key ghs_abcdef0123456789 for ops@example.com\nSTOP W8: exit 1; the journal shows where\n")
    r.touch("pilot-rollout-rc", "1")
    rc, out = r.go()
    calls = r.calls("pilot-rollout.sh")
    if rc != 1 or len(calls) != 1 or calls[0]["argv"][1] != "all":
        problems.append(f"a failed rollout should end 1 after one rollout call and no other step: {rc} {[c['argv'] for c in calls]} {out[-300:]}")
    deps = deployment_states(r)
    if len(deps) != 1 or deps[0][1] != ["in_progress", "failure"]:
        problems.append(f"a failed rollout should record in progress, then failure: {deps}")
    issues = r.open_issues()
    if len(issues) != 1:
        return problems + [f"a failed rollout should open one deploy-halt issue: {issues}"]
    rid = calls[0]["argv"][0] if calls else "?"
    body, title = issues[0]["body"], issues[0]["title"]
    if not title.startswith("deploy-halt (failed)") or rid not in title + body or "FAIL W8: these AWS credentials are account" not in body \
            or f"{rid}.log" not in body or "https://github.com/owner/repo/actions/runs/4242" not in body or "Nothing was rolled back" not in body:
        problems.append(f"the halt should name the rollout id, quote the failing step line and say where the log is: {title} {body}")
    for secret in ("688090942172", "10.1.2.3", "ghs_abcdef0123456789", "ops@example.com"):
        if secret in body or secret in title:
            problems.append(f"the halt shows {secret}")
    rc, out = r.go()
    if rc != 0 or len(r.calls("pilot-rollout.sh")) != 1:
        problems.append(f"after a failure the next run should stop on the open halt, never retry: {rc} {out[-200:]}")
    b = Rig(tmp / "breach")
    b.touch("pilot-rollout-out", "CLOSED all: rollout x is closed with a records snapshot breach at F2 (exit 46); not a pass\n")
    b.touch("pilot-rollout-rc", "46")
    rc, out = b.go()
    if rc != 1 or [d[1] for d in deployment_states(b)] != [["in_progress", "failure"]] or len(b.open_issues()) != 1 or "CLOSED all" not in b.open_issues()[0]["body"]:
        problems.append(f"an F1-F3 breach (exit 46) should be a failure with a deploy-halt issue: {rc} {deployment_states(b)} {out[-300:]}")
    return problems


def page_path(tmp):
    problems = []
    r = Rig(tmp / "page", page=True)
    r.touch("auto-said", "AUTO page")
    rc, out = r.go()
    pages, stacks = r.calls("page-release.sh"), r.calls("pilot-rollout.sh")
    if rc != 0 or len(pages) != 1 or pages[0]["argv"] != [r.to] or stacks or pages[0]["head"] != r.to or pages[0]["dirty"]:
        problems.append(f"AUTO page should run page-release.sh on main's head from a clean checkout, and no rollout: {rc} {pages} {stacks} {out[-300:]}")
    deps = deployment_states(r)
    if len(deps) != 1 or deps[0][1] != ["in_progress", "success"] or not (deps[0][2][-1] or "").startswith("page auto-"):
        problems.append(f"a page deploy should record its deployment as page: {deps}")
    r.touch("auto-said", "AUTO stack")
    r.advance()
    rc, out = r.go()
    stacks = r.calls("pilot-rollout.sh")
    if rc != 0 or len(stacks) != 1 or stacks[0]["release"] != r.release or stacks[0]["input"]["from"] != r.release:
        problems.append(f"after a page deploy the next stack deploy should start from the last stack release, whose images the host runs: {rc} {stacks} {out[-300:]}")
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
        problems.append(f"page-release.sh exit 3 should fall through to the stack path with the same input: {rc} {out[-300:]}")
    for code, mark in (("1", "deploy-halt (failed): page rollout"), ("2", "a person now"), ("130", "deploy-halt (failed): page rollout")):
        f = Rig(tmp / f"page-{code}", page=True)
        f.touch("auto-said", "AUTO page")
        f.touch("page-release-out", "FAIL page-release: the new page failed its proof\n")
        f.touch("page-release-rc", code)
        rc, out = f.go()
        issues = f.open_issues()
        if rc != 1 or f.calls("pilot-rollout.sh") or len(issues) != 1 or mark not in issues[0]["title"] or [d[1] for d in deployment_states(f)] != [["in_progress", "failure"]]:
            problems.append(f"page-release.sh exit {code} should record a failure and open a deploy-halt issue marked '{mark}', with no rollout: {rc} {[i['title'] for i in issues]} {out[-300:]}")
    return problems


def in_progress_blocks(tmp):
    problems = []
    r = Rig(tmp / "progress")
    r.deployed(r.release)
    r.deployed(r.to, states=("in_progress",), rollout="auto-20261225-010203-abcdef12")
    rc, out = r.go()
    issues = r.open_issues()
    if rc != 1 or r.calls() or r.lines("evidence-calls.jsonl") or len(issues) != 1 or "auto-20261225-010203-abcdef12" not in issues[0]["title"] + issues[0]["body"] \
            or not issues[0]["title"].startswith("deploy-halt (host unknown)"):
        problems.append(f"a second trigger while the newest deployment is recorded in progress should open a deploy-halt naming its rollout and deploy nothing: {rc} {issues} {out[-300:]}")
    rc, out = r.go()
    if rc != 0 or r.calls() or len(r.open_issues()) != 1:
        problems.append(f"the run after that should stop quietly on the open halt: {rc} {out[-200:]}")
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
        problems.append(f"the killed run should leave its deployment in progress: started {started} {deps}")
        return problems
    rid = k.calls("pilot-rollout.sh")[0]["argv"][0]
    rc, out = k.go()
    issues = k.open_issues()
    if rc != 1 or len(k.calls("pilot-rollout.sh")) != 1 or len(issues) != 1 or rid not in issues[0]["title"]:
        problems.append(f"a run that died after recording in progress should block the next run with a deploy-halt naming {rid}: {rc} {issues} {out[-300:]}")
    return problems


def desktop_conditions_wait(tmp):
    problems = []
    for n, reason in enumerate(("it is 1100 in Sydney, between 10:30 and 13:30, when Timeshift runs on this box", "a timeshift process is running on this box",
                   "io pressure avg60 is 25.00 on this box, not under 20", "containers are running on this box: some-other-stack-web-1",
                   "the rollout's longest path, 9425 s, from 0900 would reach 1030 in Sydney, when Timeshift runs on this box")):
        r = Rig(tmp / f"wait-{n}", page=True)
        r.touch("idle-out", f"WAIT {reason}\n")
        r.touch("idle-rc", "3")
        rc, out = r.go()
        if rc != 0 or f"WAIT {reason}" not in out.splitlines() or r.calls("pilot-rollout.sh") or r.calls("page-release.sh") or r.state()["deployments"] or r.open_issues():
            problems.append(f"a box that is not idle ({reason}) should print its WAIT line and exit 0 with no rollout, no deployment and no issue: {rc} {out[-300:]}")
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
    if rc == 0 or d.calls():
        problems.append(f"GitHub not answering should fail the run, not deploy or pass: {rc} {out[-200:]}")
    w = Rig(tmp / "wait-every")
    rc, out = w.go({"FBX_DEPLOY_WAIT_EVERY": "0"})
    if rc != 2 or w.state()["calls"]:
        problems.append(f"a zero wait should be refused before any call: {rc} {out[-200:]}")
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
    if j.get("permissions") != {"actions": "write", "contents": "read", "deployments": "write", "issues": "write"}:
        problems.append(f"the job should hold only actions write, contents read, deployments write and issues write: {j.get('permissions')}")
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


CASES = (halt_in_force, nothing_to_deploy, not_an_ancestor, snapshots_needed, plan_needed, stack_success, stack_failure, page_path,
         in_progress_blocks, desktop_conditions_wait, refusals_fail_hard, workflow_reads_only_main)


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
    print(f"PASS: deploy/aws/auto-deploy.sh stops quietly on an open deploy-halt issue (a plan halt only without accept), on nothing to deploy and on missing evidence; "
          f"refuses a release main never held, a deployment left in progress, a failed snapshot run and a broken input with a deploy-halt issue; starts upgrade-snapshots once when needed; "
          f"opens a plan halt with the command that clears it; prints the rollout script's WAIT line and exits 0 while the box is not idle; deploys the stack or the page from a clean checkout and records each deployment in progress, then success or failure; "
          f"a failure opens a deploy-halt issue with no address, account or key, and nothing retries; and deploy-pilot.yml runs only for main ({len(CASES)} case families)")


if __name__ == "__main__":
    main()
