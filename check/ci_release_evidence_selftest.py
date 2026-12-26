import copy
import json
import os
import subprocess
import sys
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import ci_release_evidence as ev
SCRIPT = HERE / "ci_release_evidence.sh"
FIXTURES = HERE / "fixtures" / "ci_release_evidence"
REPO = "repos/{owner}/{repo}"
RUNS = f"{REPO}/actions/workflows/ci.yml/runs?branch=main&status=completed&per_page=100"
SNAPSHOT_RUNS = f"{REPO}/actions/workflows/upgrade-snapshots.yml/runs?branch=main&status=completed&per_page=100"
FULL_JOBS = ["changes", "docs", "quick", "check", "selftests", "docker-smoke", "page-main", "page-funds", "deploy-records", "deploy-host",
             "deploy-node", "deploy-cert", "fuzz-smoke", "upgrade-rehearsal", "ci-gate"]
TARGET = "f83d0a087d035ce066c5c2ca1f6760834e7acd47"
EARLIER = "e74ad09fc7f3b059769745fcf8a0b9f57710bf35"
OLDER = "5a60e44d0cef065c5f290a42ab5a3c994d31c181"
ELSEWHERE = "a" * 40
STAMP = "%Y-%m-%dT%H:%M:%SZ"
NOW = datetime(2026, 12, 25, 12, 0, 0, tzinfo=timezone.utc)
FRESH = "2026-12-25T02:00:00Z"
FRESHER = "2026-12-25T06:00:00Z"
STALE = "2026-12-23T20:00:00Z"
FUTURE = "2026-12-25T13:00:00Z"
LONG_AGO = "2026-12-22T00:00:00Z"
TEN_DAYS = "2026-12-15T00:00:00Z"
OUT_OF_WINDOW = "2026-11-01T00:00:00Z"
WALL = datetime.now(timezone.utc)
WALL_FRESH = (WALL - timedelta(hours=10)).strftime(STAMP)
WALL_STALE = (WALL - timedelta(hours=40)).strftime(STAMP)
WALL_LATER = (WALL + timedelta(hours=80)).strftime(STAMP)
COPIED = ("ci_release_evidence.sh", "ci_release_evidence.py", "ci_classes.py", "ci_classes.toml")
WORKFLOW = ".github/workflows/upgrade-snapshots.yml"
POINTER = "deploy/aws/pilot-release"
RELEASE = "c" * 40
HOST = {}

FAKE_GH = """#!/usr/bin/env python3
import json, os, sys
answers = json.load(open(os.environ["FAKE_GH_ANSWERS"]))
if sys.argv[1:2] != ["api"] or len(sys.argv) != 3:
    sys.exit(f"fake gh: unexpected arguments {sys.argv[1:]}")
endpoint = sys.argv[2]
if endpoint not in answers:
    sys.exit(f"gh: Not Found (HTTP 404) for {endpoint}")
if answers[endpoint] is None:
    sys.exit("gh: Server Error (HTTP 502)")
print(json.dumps(answers[endpoint]))
"""


def load(name):
    return json.loads((FIXTURES / f"{name}.json").read_text())


RECORDED_RUNS, RECORDED_JOBS, RECORDED_COMPARE = load("runs"), load("jobs"), load("compare")


def full_run(run_id, sha, conclusion="success", created="2026-12-03T23:17:00Z", event="schedule", branch="main"):
    run = copy.deepcopy(RECORDED_RUNS["workflow_runs"][0])
    run.update({"id": run_id, "head_sha": sha, "conclusion": conclusion, "created_at": created, "event": event, "head_branch": branch})
    return run


def jobs(run_id, sha, change=None):
    shape = RECORDED_JOBS["jobs"][0]
    listed = []
    for i, name in enumerate(FULL_JOBS):
        job = dict(shape, id=900 + i, run_id=run_id, name=name, head_sha=sha, conclusion="success")
        listed.append(job)
    if change:
        listed = change(listed)
    return {"total_count": len(listed), "jobs": listed}


def snapshot_run(run_id, sha, conclusion="success", ended=WALL_FRESH, event="schedule", branch="main", created=None, attempt=1):
    run = full_run(run_id, sha, conclusion, created or ended, event, branch)
    run.update({"name": "upgrade-snapshots", "path": WORKFLOW, "updated_at": ended, "run_attempt": attempt})
    return run


def note(message, title="upgrade-from"):
    return {"path": ".github", "start_line": 1, "end_line": 1, "annotation_level": "notice", "title": title, "message": message, "raw_details": ""}


def notes_url(run_id):
    return f"{REPO}/check-runs/{9000 + run_id}/annotations?per_page=100"


def snapshot_jobs(run_id, sha, conclusion="success"):
    job = dict(RECORDED_JOBS["jobs"][0], id=9000 + run_id, run_id=run_id, name="upgrade-snapshots", head_sha=sha, conclusion=conclusion)
    return {"total_count": 1, "jobs": [job]}


def compare(status, files=()):
    answer = copy.deepcopy(RECORDED_COMPARE)
    answer["status"] = status
    answer["files"] = [{"filename": f, "previous_filename": p, "status": "renamed" if p else "modified"} for f, p in files]
    return answer


def answers(runs, job_lists, compares, on_main=True, target=TARGET, snapshots=None):
    snap_runs, snap_jobs, snap_compares = snapshots if snapshots is not None else (
        [snapshot_run(60, target)], {60: snapshot_jobs(60, target)}, {(target, target): compare("identical")})
    out = {RUNS: {"total_count": len(runs), "workflow_runs": runs}, SNAPSHOT_RUNS: {"total_count": len(snap_runs), "workflow_runs": snap_runs}}
    for run_id, listed in [*job_lists.items(), *snap_jobs.items()]:
        out[f"{REPO}/actions/runs/{run_id}/jobs?per_page=100"] = listed
    for run_id in snap_jobs:
        out[notes_url(run_id)] = [note(RELEASE)]
    out[f"{REPO}/compare/{target}...main"] = compare("ahead" if on_main is True else on_main)
    for (base, head), answer in [*snap_compares.items(), *compares.items()]:
        out[f"{REPO}/compare/{base}...{head}"] = answer
    return out


def full_on_target(snapshots):
    return answers(recorded_with(full_run(1, TARGET)), {1: jobs(1, TARGET)}, {(TARGET, TARGET): compare("identical")}, snapshots=snapshots)


def recorded_with(*extra):
    return [*extra, *(dict(r, event="pull_request") for r in copy.deepcopy(RECORDED_RUNS["workflow_runs"]))]


def cases():
    green = full_run(1, TARGET)
    yield "a green FULL run on the target itself", "yes", answers(
        recorded_with(green), {1: jobs(1, TARGET)}, {(TARGET, TARGET): compare("identical")})
    earlier = full_run(2, EARLIER)
    page_docs = [("specs/001zk-page-design.md", None), ("deploy/front/site/app.css", None), ("README.md", None)]
    yield "a green FULL run on an ancestor with only docs and page changes since", "yes", answers(
        recorded_with(earlier), {2: jobs(2, EARLIER)}, {(EARLIER, TARGET): compare("ahead", page_docs)})
    yield "a green FULL run on an ancestor with the recorded Rust changes since", "no", answers(
        recorded_with(earlier), {2: jobs(2, EARLIER)}, {(EARLIER, TARGET): RECORDED_COMPARE})
    yield "a green FULL run on an ancestor with an API change since", "no", answers(
        recorded_with(earlier), {2: jobs(2, EARLIER)}, {(EARLIER, TARGET): compare("ahead", [("crates/fbx-api/src/http.rs", None)])})
    yield "a rename out of fbx-core into specs since the FULL run", "no", answers(
        recorded_with(earlier), {2: jobs(2, EARLIER)}, {(EARLIER, TARGET): compare("ahead", [("specs/engine.rs", "crates/fbx-core/src/engine.rs")])})
    yield "a new top-level path since the FULL run", "no", answers(
        recorded_with(earlier), {2: jobs(2, EARLIER)}, {(EARLIER, TARGET): compare("ahead", [("newtool/run.sh", None)])})
    yield "300 docs files since the FULL run, the compare API's cap", "no", answers(
        recorded_with(earlier), {2: jobs(2, EARLIER)}, {(EARLIER, TARGET): compare("ahead", [(f"specs/many/{i}.md", None) for i in range(300)])})
    failed = full_run(3, EARLIER, conclusion="failure", created="2026-12-04T23:17:00Z")
    older = full_run(4, OLDER, created="2026-12-02T23:17:00Z")
    yield "the latest FULL run on an ancestor failed, an older one was green", "no", answers(
        recorded_with(failed, older), {3: jobs(3, EARLIER), 4: jobs(4, OLDER)},
        {(EARLIER, TARGET): compare("ahead"), (OLDER, TARGET): compare("ahead")})
    yield "the latest FULL run was cancelled", "no", answers(
        recorded_with(full_run(5, TARGET, conclusion="cancelled")), {5: jobs(5, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "only pull request runs, no FULL run", "no", answers(recorded_with(), {}, {})
    yield "a push run on main, every FULL job green, counts as FULL now that a push to main runs everything", "yes", answers(
        recorded_with(full_run(9, TARGET, event="push")), {9: jobs(9, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "a push run on main that ran only the main class is not a whole FULL run", "no", answers(
        recorded_with(full_run(9, TARGET, event="push")), {9: jobs(9, TARGET, lambda js: [j for j in js if j["name"] in ("changes", "quick", "ci-gate")])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run on a branch other than main", "no", answers(
        recorded_with(full_run(6, TARGET, branch="ci/risk-selected-jobs")), {6: jobs(6, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "a manual run on main counts as FULL", "yes", answers(
        recorded_with(full_run(7, TARGET, event="workflow_dispatch")), {7: jobs(7, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "a FULL run with a skipped job is not a whole FULL run", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [dict(j, conclusion="skipped") if j["name"] == "deploy-cert" else j for j in js])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run with a cancelled job", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [dict(j, conclusion="cancelled") if j["name"] == "page-funds" else j for j in js])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run of an older workflow missing a job", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [j for j in js if j["name"] != "selftests"])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run whose upgrade rehearsal failed", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [dict(j, conclusion="failure") if j["name"] == "upgrade-rehearsal" else j for j in js])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run with no upgrade rehearsal job", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [j for j in js if j["name"] != "upgrade-rehearsal"])},
        {(TARGET, TARGET): compare("identical")})
    yield "the recorded push run's jobs, which are not the FULL class", "no", answers(
        recorded_with(green), {1: RECORDED_JOBS}, {(TARGET, TARGET): compare("identical")})
    later = full_run(8, ELSEWHERE, created="2026-12-05T23:17:00Z")
    yield "a newer FULL run on a commit that is not an ancestor is passed over", "yes", answers(
        recorded_with(later, green), {1: jobs(1, TARGET), 8: jobs(8, ELSEWHERE)},
        {(ELSEWHERE, TARGET): compare("diverged"), (TARGET, TARGET): compare("identical")})
    yield "FULL runs only on commits that are not ancestors", "no", answers(
        recorded_with(later), {8: jobs(8, ELSEWHERE)}, {(ELSEWHERE, TARGET): compare("behind")})
    yield "a target that is not on main", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET)}, {(TARGET, TARGET): compare("identical")}, on_main="diverged")
    yield "a green FULL run with no upgrade-snapshots run", "no", full_on_target(([], {}, {}))
    yield "a green FULL run and a green upgrade-snapshots run on the target that ended 10 h ago", "yes", full_on_target(None)
    yield "a green FULL run and a green upgrade-snapshots run on the target that ended 40 h ago", "no", full_on_target((
        [snapshot_run(64, TARGET, ended=WALL_STALE)], {64: snapshot_jobs(64, TARGET)}, {}))
    yield "an upgrade-snapshots run that was cancelled", "no", full_on_target((
        [snapshot_run(64, TARGET, conclusion="cancelled")], {64: snapshot_jobs(64, TARGET, "cancelled")}, {}))
    yield "an upgrade-snapshots run whose job was skipped", "no", full_on_target((
        [snapshot_run(65, TARGET)], {65: snapshot_jobs(65, TARGET, "skipped")}, {}))
    yield "an upgrade-snapshots run on a branch other than main", "no", full_on_target((
        [snapshot_run(66, TARGET, branch="ci/risk-selected-jobs")], {66: snapshot_jobs(66, TARGET)}, {}))
    yield "an upgrade-snapshots run started by a pull request", "no", full_on_target((
        [snapshot_run(67, TARGET, event="pull_request")], {67: snapshot_jobs(67, TARGET)}, {}))
    yield "an upgrade-snapshots run started by a push to main counts", "yes", full_on_target((
        [snapshot_run(67, TARGET, event="push")], {67: snapshot_jobs(67, TARGET)}, {}))
    broken = full_on_target(None)
    broken[SNAPSHOT_RUNS] = None
    yield "the API fails on the upgrade-snapshots runs", "error", broken
    broken = full_on_target(None)
    del broken[f"{REPO}/actions/runs/60/jobs?per_page=100"]
    yield "the API has no jobs for the upgrade-snapshots run", "error", broken
    yield "the API fails", "error", answers(recorded_with(green), {1: None}, {(TARGET, TARGET): compare("identical")})
    broken = answers(recorded_with(green), {1: jobs(1, TARGET)}, {(TARGET, TARGET): compare("identical")})
    del broken[f"{REPO}/compare/{TARGET}...main"]
    yield "the API cannot say whether the target is on main", "error", broken


def run(tmp, answer, args, script=SCRIPT, env_now=None, extra=None):
    handle, name = tempfile.mkstemp(dir=tmp, suffix=".json")
    os.close(handle)
    path = Path(name)
    path.write_text(json.dumps(answer))
    env = dict(os.environ, FAKE_GH_ANSWERS=str(path), PATH=f"{tmp}/bin:{os.environ['PATH']}")
    if env_now:
        env["FBX_EVIDENCE_NOW"] = env_now
    env.pop("FBX_PILOT_RELEASE", None)
    env.update(extra or {})
    return subprocess.run([str(script), *args], capture_output=True, text=True, env=env, timeout=300)


def git(root, *args, env=None, data=None):
    r = subprocess.run(["git", "-C", str(root), *args], capture_output=True, env=env, input=data, check=False)
    if r.returncode != 0:
        sys.exit(f"FAIL: git {' '.join(args)} exited {r.returncode}: {r.stderr.decode(errors='replace').strip()}")
    return r.stdout.decode().strip()


class Planted:
    def __init__(self, tmp):
        self.tmp = Path(tmp)
        self.root = self.tmp / "repo"
        self.tmp.mkdir()
        git(self.tmp, "init", "-q", str(self.root))
        common = git(HERE.parent, "rev-parse", "--path-format=absolute", "--git-common-dir")
        (self.root / ".git" / "objects" / "info" / "alternates").write_text(f"{common}/objects\n")
        self.base = git(HERE.parent, "rev-parse", "HEAD")
        (self.root / "check").mkdir()
        for name in COPIED:
            (self.root / "check" / name).write_bytes((HERE / name).read_bytes())
            (self.root / "check" / name).chmod((HERE / name).stat().st_mode)
        self.script = self.root / "check" / "ci_release_evidence.sh"
        self.count = 0

    def text(self, sha, path):
        return git(self.root, "cat-file", "blob", f"{sha}:{path}") + "\n"

    def plant(self, parent, changes):
        self.count += 1
        env = dict(os.environ, GIT_INDEX_FILE=str(self.tmp / f"index-{self.count}"), GIT_AUTHOR_NAME="selftest", GIT_AUTHOR_EMAIL="selftest@invalid",
                   GIT_COMMITTER_NAME="selftest", GIT_COMMITTER_EMAIL="selftest@invalid", GIT_AUTHOR_DATE="2026-12-25T00:00:00Z",
                   GIT_COMMITTER_DATE="2026-12-25T00:00:00Z")
        git(self.root, "read-tree", parent, env=env)
        for path, content in changes.items():
            if content is None:
                git(self.root, "update-index", "--force-remove", path, env=env)
                continue
            oid = git(self.root, "hash-object", "-w", "--stdin", data=content.encode())
            git(self.root, "update-index", "--add", "--cacheinfo", f"100644,{oid},{path}", env=env)
        tree = git(self.root, "write-tree", env=env)
        return git(self.root, "commit-tree", tree, "-p", parent, "-m", f"planted {self.count}", env=env)

    def touched(self, parent, *paths):
        return self.plant(parent, {p: self.text(parent, p) + "planted\n" for p in paths})


def snapshot_answers(runs, job_lists, later=(), notes=None):
    out = {SNAPSHOT_RUNS: {"total_count": len(runs) + sum(len(r) for r in later), "workflow_runs": runs}}
    for run_id, listed in (notes or {}).items():
        out[notes_url(run_id)] = listed
    for n, page in enumerate(later, start=2):
        out[f"{SNAPSHOT_RUNS}&page={n}"] = {"total_count": out[SNAPSHOT_RUNS]["total_count"], "workflow_runs": page}
    for run_id, listed in job_lists.items():
        out[f"{REPO}/actions/runs/{run_id}/jobs?per_page=100"] = listed
    return out


def green_on(run_id, sha, ended=FRESH, conclusion="success", job="success", event="schedule", created=None, attempt=1, upgrade_from=None):
    notes = [note(upgrade_from or HOST["sha"])] if upgrade_from != [] else []
    return (snapshot_run(run_id, sha, conclusion=conclusion, ended=ended, event=event, created=created, attempt=attempt),
            {run_id: snapshot_jobs(run_id, sha, job)}, {run_id: notes})


def covered_by(*made):
    runs, listed, notes = [], {}, {}
    for run_, jobs_, notes_ in sorted(made, key=lambda m: m[0]["updated_at"], reverse=True):
        runs.append(run_)
        listed.update(jobs_)
        notes.update(notes_)
    return snapshot_answers(runs, listed, notes=notes)


def needs_cases(p):
    host = base = HOST["sha"] = p.base
    on_base = covered_by(green_on(70, base))
    for what, paths in (("a docs-only change", ["README.md", "docs/pilot-runbook.md"]),
                        ("a CI change outside the snapshot run", [".github/workflows/ci.yml", "check/page_contrast.py"]),
                        ("a deploy-tooling change", ["deploy/aws/pilot-rollout.sh"]),
                        ("a change to a workspace crate the exchange binary does not depend on", ["crates/fbx-verifier/src/lib.rs"]),
                        ("a change to deploy/aws/pilot-release, which the run's recorded FROM replaces", [POINTER])):
        yield f"{what} after a green run on the parent", "no", host, p.touched(base, *paths), on_base, ["run 70", base]
    yield "a change to a replaying crate's integration test and example after a green run on the parent", "no", host, p.touched(
        base, "crates/fbx-server/tests/writer.rs", "crates/fbx-io/examples/readback_speed.rs"), on_base, ["run 70"]
    for what, paths in (("a page-only change to the script and style, which no rehearsal check reads", ["deploy/front/site/app.js", "deploy/front/site/app.css"]),
                        ("a page-only change to the page, its logo and vendored script", ["deploy/front/site/index.html", "deploy/front/site/logo.svg",
                                                                                          "deploy/front/site/vendor/qrcode.js"]),
                        ("a page-only change to the docs, terms, llms.txt and OpenAPI pages the front serves", [
                            "deploy/front/site/docs/index.html", "deploy/front/site/terms/index.html", "deploy/front/site/llms.txt",
                            "deploy/front/site/openapi.json"])):
        yield f"{what} after a green run on the parent", "no", host, p.touched(base, *paths), on_base, ["run 70", base]
    yield "a new static page file after a green run on the parent", "no", host, p.plant(
        base, {"deploy/front/site/planted.svg": "<svg/>\n"}), on_base, ["run 70", base]
    yield "a static page file removed after a green run on the parent", "no", host, p.plant(
        base, {"deploy/front/site/llms.txt": None}), on_base, ["run 70", base]
    for what, paths in (("a change to the front proxy's Caddyfile", ["deploy/front/Caddyfile"]),
                        ("a change to the front image's Dockerfile", ["deploy/front/Dockerfile"]),
                        ("a change to the script the front image build runs on the page", ["deploy/front/fingerprint.sh"]),
                        ("a page change mixed with a front proxy change", ["deploy/front/site/app.js", "deploy/front/Caddyfile"]),
                        ("a page change mixed with a replaying crate change", ["deploy/front/site/app.js", "crates/fbx-server/src/lib.rs"])):
        yield f"{what} after a green run on the parent", "yes", host, p.touched(base, *paths), on_base, ["run 70", paths[-1]]
    named = p.plant(base, {"check/upgrade_rehearsal.py": p.text(base, "check/upgrade_rehearsal.py") + "LLMS = ROOT / \"deploy/front/site/llms.txt\"\n"})
    yield "a static page file the judge script names, changed after a green run on the parent that named it", "yes", host, p.touched(
        named, "deploy/front/site/llms.txt"), covered_by(green_on(86, named)), ["run 86", "deploy/front/site/llms.txt"]
    copied = p.plant(base, {"deploy/front/Dockerfile": p.text(base, "deploy/front/Dockerfile") + "COPY site/llms.txt /etc/caddy/llms.txt\n"})
    yield "a static page file the front's Dockerfile copies by name, changed after a green run on the parent that copied it", "yes", host, p.touched(
        copied, "deploy/front/site/llms.txt"), covered_by(green_on(87, copied)), ["run 87", "deploy/front/site/llms.txt"]
    for what, paths in (("a change to a replaying crate", ["crates/fbx-server/src/lib.rs"]),
                        ("a change to the journal crate", ["crates/fbx-journal/src/lib.rs"]),
                        ("a Cargo.lock change", ["Cargo.lock"]),
                        ("a toolchain file change", ["rust-toolchain.toml"]),
                        ("a Dockerfile change", ["Dockerfile"]),
                        ("a change to the upgrade-snapshots workflow", [WORKFLOW]),
                        ("a change to the judge script the workflow calls", ["check/upgrade_rehearsal.py"]),
                        ("a change to a module the judge script imports", ["check/kratos_flows.py"]),
                        ("a change to a shell step the workflow calls", ["check/ci_slot.sh"]),
                        ("a change to a fixture a replaying crate includes", ["check/switch_fixture.json"]),
                        ("a change to the set definition", ["check/ci_release_evidence.py"]),
                        ("a change to the helper that names the release a run upgrades from", ["deploy/aws/rollout/pilot_release.py"])):
        yield f"{what} after a green run on the parent", "yes", host, p.touched(base, *paths), on_base, ["run 70"]
    yield "a new migration after a green run on the parent", "yes", host, p.plant(
        base, {"crates/fbx-io/migrations/V999__planted.sql": "SELECT 1;\n"}), on_base, []
    yield "a new top-level path after a green run on the parent", "yes", host, p.plant(base, {"newtool/run.sh": "#!/bin/sh\n"}), on_base, []
    page = p.touched(base, "README.md")
    yield "no completed upgrade-snapshots run at all", "yes", host, page, snapshot_answers([], {}), ["no completed upgrade-snapshots run"]
    yield "only pull request runs of upgrade-snapshots", "yes", host, page, covered_by(green_on(73, base, event="pull_request")), []
    yield "the covering run ended 40 h ago", "yes", host, page, covered_by(green_on(74, base, ended=STALE)), ["36 h"]
    yield "the covering run ended in the future", "yes", host, page, covered_by(green_on(81, base, ended=FUTURE)), ["future"]
    yield "the covering run has no end time", "yes", host, page, snapshot_answers(
        [{k: v for k, v in snapshot_run(75, base).items() if k != "updated_at"}], {75: snapshot_jobs(75, base)}), []
    yield "the newest run with the same digest failed, an older one was green", "yes", host, page, covered_by(
        green_on(76, base), green_on(77, page, ended=FRESHER, conclusion="failure", job="failure")), ["run 77"]
    yield "the newest run with the same digest has its job skipped", "yes", host, page, covered_by(
        green_on(78, page, ended=FRESHER, job="skipped")), ["run 78"]
    changed = p.touched(base, "crates/fbx-server/src/lib.rs")
    reverted = p.plant(changed, {"crates/fbx-server/src/lib.rs": p.text(base, "crates/fbx-server/src/lib.rs")})
    yield "inputs changed then reverted, a newer green run on the changed commit", "no", host, reverted, covered_by(
        green_on(71, base), green_on(72, changed, ended=FRESHER)), ["run 71", base]
    yield "a newer green run on a commit with other inputs is passed over", "no", host, page, covered_by(
        green_on(70, base), green_on(72, changed, ended=FRESHER)), ["run 70"]
    yield "only a green run on a commit with other inputs", "yes", host, page, covered_by(green_on(72, changed)), [changed]
    yield "the host runs a release whose snapshot inputs match the one the covering run upgraded from", "no", p.touched(
        host, "README.md"), page, on_base, ["run 70"]
    yield "the host runs a release with other snapshot inputs than the one the covering run upgraded from", "yes", p.touched(
        host, "crates/fbx-server/src/lib.rs"), page, on_base, [host]
    fillers = [snapshot_run(1000 + i, ELSEWHERE, ended=LONG_AGO, created=LONG_AGO) for i in range(99)]
    green = snapshot_run(90, base, ended=FRESH, created=FRESH)
    rerun = green_on(91, page, ended=FRESHER, created=TEN_DAYS, conclusion="cancelled", job="cancelled", attempt=2)
    full_page = sorted([green, *fillers], key=lambda r: r["created_at"], reverse=True)
    yield "a newer cancelled rerun with the same digest on the second page of runs blocks a green run on the first", "yes", host, page, snapshot_answers(
        full_page, {90: snapshot_jobs(90, base), **rerun[1]}, later=[[rerun[0]]], notes={90: [note(host)], **rerun[2]}), ["run 91"]
    old_fillers = [snapshot_run(1000 + i, ELSEWHERE, ended=OUT_OF_WINDOW, created=OUT_OF_WINDOW) for i in range(99)]
    yield "a full first page whose oldest run is older than any rerun can be is the last page read", "no", host, page, snapshot_answers(
        sorted([green, *old_fillers], key=lambda r: r["created_at"], reverse=True), {90: snapshot_jobs(90, base)}, notes={90: [note(host)]}), ["run 90"]
    yield "the covering run upgraded from the host although deploy/aws/pilot-release names another commit", "no", host, page, covered_by(
        green_on(82, base, upgrade_from=host)), ["run 82", f"upgraded from {host}"]
    yield "the covering run left no upgrade-from annotation", "yes", host, page, covered_by(green_on(83, base, upgrade_from=[])), ["upgrade-from"]
    two = green_on(84, base)
    two[2][84].append(note("d" * 40))
    yield "the covering run left two different upgrade-from annotations", "yes", host, page, covered_by(two), ["upgrade-from"]
    yield "an annotation with another title does not name the release", "yes", host, page, covered_by(
        (lambda m: (m[0], m[1], {85: [note(host, title="something-else")]}))(green_on(85, base))), ["upgrade-from"]
    yield "a fresh run on a commit this clone does not have", "error", host, page, covered_by(green_on(80, ELSEWHERE)), []


def gate_cases(p):
    base = p.base
    other = p.touched(base, "crates/fbx-server/src/lib.rs")
    for what, want, target, release, env in (
            ("a docs-only change, no host release given, so the run's release is not compared", "yes", p.touched(base, "README.md"), other, {}),
            ("a page-only change", "yes", p.touched(base, "deploy/front/site/app.css"), RELEASE, {}),
            ("a front proxy config change", "no", p.touched(base, "deploy/front/Caddyfile"), RELEASE, {}),
            ("a replaying crate change", "no", p.touched(base, "crates/fbx-server/src/lib.rs"), RELEASE, {}),
            ("a docs-only change, FBX_PILOT_RELEASE naming another release, which only needs-snapshots compares", "yes", p.touched(base, "README.md"), other,
             {"FBX_PILOT_RELEASE": base}),
            ("a docs-only change, FBX_PILOT_RELEASE naming the release the run upgraded from", "yes", p.touched(base, "README.md"), other,
             {"FBX_PILOT_RELEASE": other})):
        made = green_on(61, base, ended=WALL_FRESH, upgrade_from=release)
        answer = answers(recorded_with(full_run(1, target)), {1: jobs(1, target)}, {(target, target): compare("identical")}, target=target,
                         snapshots=([made[0]], made[1], {}))
        answer[notes_url(61)] = made[2][61]
        yield f"the gate on {what}, with a green FULL run on it and a green upgrade-snapshots run on its parent", want, target, answer, env


def reader(answer):
    def read(endpoint):
        if endpoint not in answer:
            raise ev.ApiError(f"gh: Not Found (HTTP 404) for {endpoint}")
        if answer[endpoint] is None:
            raise ev.ApiError("gh: Server Error (HTTP 502)")
        return copy.deepcopy(answer[endpoint])
    return read


def decide(tree, host, target, answer):
    try:
        said, why = ev.needs_snapshots(host, target, tree=tree, now=NOW, read=reader(answer))
    except (ev.ApiError, ev.GitError) as e:
        return "error", str(e)
    return said, f"{said} " + "; ".join(why)


def main():
    fails, total = 0, 0
    with tempfile.TemporaryDirectory() as tmp:
        (Path(tmp) / "bin").mkdir()
        gh = Path(tmp) / "bin" / "gh"
        gh.write_text(FAKE_GH)
        gh.chmod(0o755)
        for what, want, answer in cases():
            total += 1
            r = run(tmp, answer, [TARGET])
            got = {0: "yes", 1: "no", 2: "error"}.get(r.returncode, f"exit {r.returncode}")
            said = r.stdout.startswith(f"{want}: ") if want != "error" else not r.stdout and "FAIL" in r.stderr
            if got != want or not said:
                fails += 1
                print(f"FAIL {what}: {got}, want {want}: {r.stdout.strip()} {r.stderr.strip()}")
        for args in ([], [TARGET[:12]], ["main"], [TARGET, TARGET], ["needs-snapshots"], ["needs-snapshots", TARGET],
                     ["needs-snapshots", TARGET[:12], TARGET], ["needs-snapshots", TARGET, TARGET, TARGET]):
            total += 1
            r = run(tmp, {}, args)
            if r.returncode != 2:
                fails += 1
                print(f"FAIL the arguments {args} exited {r.returncode}, not 2")
        p = Planted(Path(tmp) / "planted")
        tree = ev.Tree(p.root)
        for what, want, source, target, answer, named in needs_cases(p):
            total += 1
            got, text = decide(tree, source, target, answer)
            ok = got == want and (want == "error" or (all(n in text for n in named) and (want == "yes" or text.count("digest") >= 2)))
            if not ok:
                fails += 1
                print(f"FAIL needs-snapshots, {what}: {got}, want {want} naming {named}: {text[-700:]}")
        for what, want, target, answer, env in gate_cases(p):
            total += 1
            r = run(tmp, answer, [target], script=p.script, extra=env)
            got = {0: "yes", 1: "no", 2: "error"}.get(r.returncode, f"exit {r.returncode}")
            if got != want or not r.stdout.startswith(f"{want}: "):
                fails += 1
                print(f"FAIL {what}: {got}, want {want}: {r.stdout.strip()} {r.stderr.strip()[-600:]}")
        HOST["sha"] = p.base
        docs = p.touched(p.base, "README.md")
        for what, env_now, want in (("the command line on a run that ended 10 h ago", None, "no "),
                                    ("the command line with FBX_EVIDENCE_NOW set 80 h ahead, which the real gate ignores", WALL_LATER, "no ")):
            total += 1
            r = run(tmp, covered_by(green_on(70, p.base, ended=WALL_FRESH)), ["needs-snapshots", p.base, docs], script=p.script, env_now=env_now)
            if r.returncode != 0 or not r.stdout.startswith(want) or "run 70" not in r.stdout:
                fails += 1
                print(f"FAIL {what}: exit {r.returncode}, want {want.strip()}: {r.stdout.strip()} {r.stderr.strip()[-400:]}")
    if fails:
        sys.exit(f"{fails} of {total} cases failed")
    print(f"PASS: ci_release_evidence.sh says yes only for a target on main whose latest FULL run on it or an ancestor is green in every FULL job, "
          f"with only docs and page paths changed since, and whose newest upgrade-snapshots run on a commit with the same snapshot inputs digest (static page files under deploy/front/site left out unless a file the run reads names one; the front's Caddyfile, Dockerfile and fingerprint.sh kept) is green and ended within 36 h; needs-snapshots says no only then, and only when the host runs the release that run upgraded from or one with the same inputs; yes otherwise, and fails on a broken API answer, a missing commit or bad arguments ({total} cases, recorded API answers, planted commits on this checkout's HEAD)")


if __name__ == "__main__":
    main()
