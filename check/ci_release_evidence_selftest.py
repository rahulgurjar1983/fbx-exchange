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
FULL_JOBS = sorted(set(ev.ALWAYS) | set(ev.ci_classes.load()[0][ev.ci_classes.FULL]))
DEEP_JOBS = ["page-main", "page-funds", "deploy-play", "upgrade-rehearsal"]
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


def with_walk(answer):
    return dict(answer, jobs=[*answer["jobs"], dict(answer["jobs"][0], id=1, name="page-walk", conclusion="success")])


RECORDED_RUNS, RECORDED_JOBS, RECORDED_COMPARE, HOSTED_JOBS = load("runs"), load("jobs"), load("compare"), with_walk(load("jobs-hosted"))
HOSTED_FULL_JOBS = with_walk(load("jobs-hosted-full"))


def full_run(run_id, sha, conclusion="success", created="2026-12-03T23:17:00Z", event="push", branch="main"):
    run = copy.deepcopy(RECORDED_RUNS["workflow_runs"][0])
    run.update({"id": run_id, "head_sha": sha, "conclusion": conclusion, "created_at": created, "event": event, "head_branch": branch})
    return run


def jobs(run_id, sha, change=None):
    shape = RECORDED_JOBS["jobs"][0]
    listed = []
    for i, name in enumerate(FULL_JOBS):
        job = dict(shape, id=900 + i, run_id=run_id, name=name, head_sha=sha, conclusion="success")
        listed.append(job)
    listed += [dict(shape, id=950 + i, run_id=run_id, name=name, head_sha=sha, conclusion="skipped") for i, name in enumerate(DEEP_JOBS)]
    if change:
        listed = change(listed)
    return {"total_count": len(listed), "jobs": listed}


def hosted_jobs(run_id, sha, change=None, *, recorded=False, with_mcp=True):
    fixture = HOSTED_FULL_JOBS if recorded else HOSTED_JOBS
    listed = [dict(j, run_id=run_id, head_sha=sha, conclusion=j["conclusion"] if recorded else "success") for j in fixture["jobs"]]
    if with_mcp:
        listed.append(dict(listed[0], id=951, name="mcp", conclusion="success"))
    if change:
        listed = change(listed)
    return {"total_count": len(listed), "jobs": listed}


def snapshot_run(run_id, sha, conclusion="success", ended=WALL_FRESH, event="workflow_dispatch", branch="main", created=None, attempt=1):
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
    yield "a push run on main, every FULL job green, counts as FULL", "yes", answers(
        recorded_with(full_run(9, TARGET, event="push")), {9: jobs(9, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "a push run on main that ran only the main class is not a whole FULL run", "no", answers(
        recorded_with(full_run(9, TARGET, event="push")), {9: jobs(9, TARGET, lambda js: [j for j in js if j["name"] in ("changes", "quick", "ci-gate")])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run on a branch other than main", "no", answers(
        recorded_with(full_run(6, TARGET, branch="ci/risk-selected-jobs")), {6: jobs(6, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "a manual run on main counts as FULL", "yes", answers(
        recorded_with(full_run(7, TARGET, event="workflow_dispatch")), {7: jobs(7, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "a FULL run with a skipped job is not a whole FULL run", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [dict(j, conclusion="skipped") if j["name"] == "docker-smoke" else j for j in js])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run with a cancelled job", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [dict(j, conclusion="cancelled") if j["name"] == "page-walk" else j for j in js])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run of an older workflow missing a job", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [j for j in js if j["name"] != "selftests"])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run whose deep job ran and failed", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [dict(j, conclusion="failure") if j["name"] == "deploy-play" else j for j in js])},
        {(TARGET, TARGET): compare("identical")})
    yield "a FULL run with a skipped job no class names", "no", answers(
        recorded_with(green), {1: jobs(1, TARGET, lambda js: [*js, dict(js[0], id=990, name="deploy-extra", conclusion="skipped")])},
        {(TARGET, TARGET): compare("identical")})
    yield "a red nightly run on the target after its green push run, which the nightly issue reports", "yes", answers(
        recorded_with(full_run(11, TARGET, conclusion="failure", created="2026-12-04T15:17:00Z", event="schedule"), green), {1: jobs(1, TARGET)},
        {(TARGET, TARGET): compare("identical")})
    yield "only a green nightly run, which is not a release run", "no", answers(
        recorded_with(full_run(11, TARGET, event="schedule")), {11: jobs(11, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "a green FULL run on hosted runners, whose check job is a matrix of named legs", "yes", answers(
        recorded_with(green), {1: hosted_jobs(1, TARGET)}, {(TARGET, TARGET): compare("identical")})
    yield "the recorded hosted FULL run predates the required MCP job", "no", answers(
        recorded_with(green), {1: hosted_jobs(1, TARGET, recorded=True, with_mcp=False)}, {(TARGET, TARGET): compare("identical")})
    yield "the recorded hosted FULL job set with a successful MCP job", "yes", answers(
        recorded_with(green), {1: hosted_jobs(1, TARGET, recorded=True)}, {(TARGET, TARGET): compare("identical")})
    yield "the recorded hosted FULL run with its walk skipped", "no", answers(
        recorded_with(green), {1: hosted_jobs(1, TARGET, lambda js: [dict(j, conclusion="skipped") if j["name"] == "page-walk" else j for j in js], recorded=True)},
        {(TARGET, TARGET): compare("identical")})
    yield "a hosted FULL run with one check leg failed", "no", answers(
        recorded_with(green), {1: hosted_jobs(1, TARGET, lambda js: [dict(j, conclusion="failure") if j["name"] == "check (fbx-journal)" else j for j in js])},
        {(TARGET, TARGET): compare("identical")})
    yield "a hosted FULL run with one check leg skipped", "no", answers(
        recorded_with(green), {1: hosted_jobs(1, TARGET, lambda js: [dict(j, conclusion="skipped") if j["name"] == "check (workspace)" else j for j in js])},
        {(TARGET, TARGET): compare("identical")})
    yield "a hosted FULL run with no check leg", "no", answers(
        recorded_with(green), {1: hosted_jobs(1, TARGET, lambda js: [j for j in js if not j["name"].startswith("check ")])},
        {(TARGET, TARGET): compare("identical")})
    yield "a hosted FULL run whose only check-like jobs are named checks (...) or check-extra", "no", answers(
        recorded_with(green), {1: hosted_jobs(1, TARGET, lambda js: [dict(j, name="checks " + j["name"][6:]) if j["name"].startswith("check (") else j for j in js]
                                              + [dict(js[0], id=1, name="check-extra")])},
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
    yield "an upgrade-snapshots run started by a schedule does not count", "no", full_on_target((
        [snapshot_run(68, TARGET, event="schedule")], {68: snapshot_jobs(68, TARGET)}, {}))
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


def green_on(run_id, sha, ended=FRESH, conclusion="success", job="success", event="workflow_dispatch", created=None, attempt=1, upgrade_from=None):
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
    base = p.base
    host = HOST["sha"] = p.touched(base, "crates/fbx-io/src/lib.rs")
    on_base = covered_by(green_on(70, base))
    for what, paths in (("a docs-only change", ["README.md", "docs/pilot-runbook.md"]),
                        ("a CI change outside the snapshot run", [".github/workflows/ci.yml", "check/page_contrast.py"]),
                        ("a deploy-tooling change", ["deploy/aws/pilot-rollout.sh"]),
                        ("a change to a workspace crate the exchange binary does not depend on", ["crates/fbx-verifier/src/lib.rs"]),
                        ("a change to deploy/aws/pilot-release, which the run's recorded FROM replaces", [POINTER])):
        yield f"{what} after a green run on the parent", "no", host, p.touched(base, *paths), on_base, ["run 70", base]
    yield "a change to a replaying crate's integration test and example after a green run on the parent", "no", host, p.touched(
        base, "crates/fbx-server/tests/writer.rs", "crates/fbx-io/examples/readback_speed.rs"), on_base, ["run 70"]
    for what, paths in (("a page-only change, which the rehearsal builds into its front image", ["deploy/front/site/app.css"]),
                        ("a change to a replaying crate", ["crates/fbx-server/src/lib.rs"]),
                        ("a change to the journal crate", ["crates/fbx-journal/src/lib.rs"]),
                        ("a Cargo.lock change", ["Cargo.lock"]),
                        ("a toolchain file change", ["rust-toolchain.toml"]),
                        ("a Dockerfile change", ["Dockerfile"]),
                        ("a change to the upgrade-snapshots workflow", [WORKFLOW]),
                        ("a change to the judge script the workflow calls", ["check/upgrade_rehearsal.py"]),
                        ("a change to a module the judge script imports", ["check/kratos_flows.py"]),
                        ("a change to a shell step the workflow calls", ["check/ci_docker_mirror.sh"]),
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


ENGINE_MEMBERS = (
    *(f"crates/fbx-{c}/{f}" for c in ("api", "budget", "core", "io", "journal", "server") for f in ("src/lib.rs", "Cargo.toml")),
    "crates/fbx-api/src/main.rs", "crates/fbx-api/src/http.rs", "crates/fbx-api/src/service.rs", "crates/fbx-api/src/launch_terms.rs", "crates/fbx-api/build.rs",
    "crates/fbx-io/build.rs", "crates/fbx-io/migrations/V1__journal.sql", "crates/fbx-api/migrations/V1__api_keys.sql", "Cargo.toml", "Cargo.lock", "Dockerfile",
    ".dockerignore", "rust-toolchain.toml", "check/production_binary.sh", "check/switch_fixture.json", "deploy/fbx-chronyc", "deploy/compose.yaml",
    "deploy/snapshot/apt-snapshot", "deploy/postgres/Dockerfile", "deploy/aws/pilot-settings.json", "deploy/aws/compose.pilot.yaml",
    "deploy/aws/ansible/pilot-phase.yml", "deploy/aws/ansible/pilot-inputs.yml", "deploy/aws/push-images.sh", "deploy/aws/pilot-play.sh", "deploy/aws/launch-terms.sh")
NOT_ENGINE = ("README.md", "deploy/front/site/app.css", "deploy/front/Dockerfile", "check/upgrade_rehearsal.py", "deploy/aws/pilot-rollout.sh", WORKFLOW,
              "crates/fbx-verifier/src/lib.rs", "crates/fbx-server/tests/writer.rs")


def engine_cases(p):
    host = HOST["sha"] = p.base
    none, same = snapshot_answers([], {}), ["no completed upgrade-snapshots run", f"the same engine as the host's {host}"]
    page = p.touched(host, *NOT_ENGINE)
    allowed = ("no", host, page, none, same)
    yield "a_page_and_tooling_change_needs_no_run_when_the_host_holds_the_same_engine", [allowed]
    server = "crates/fbx-server/Cargo.toml"
    verifier = "crates/fbx-verifier/src/lib.rs"
    manifest = p.text(host, server).replace('fbx-verifier = { path = "../fbx-verifier" }\n', "")
    target = p.touched(host, verifier)
    yield "the_test_only_verifier_does_not_change_the_engine", [("no", host, target, none, same)]
    for kind in ("build-dependencies", "target.'cfg(unix)'.dependencies"):
        linked = p.plant(host, {server: manifest + f'\n[{kind}]\nverify = {{ package = "fbx-verifier", path = "../fbx-verifier" }}\n'})
        yield f"a_verifier_linked_through_{kind}_is_part_of_the_engine", [
            ("yes", linked, p.touched(linked, verifier), none, [f"another engine: {verifier} differ"])]
    for path in ENGINE_MEMBERS:
        yield f"a_change_to_{path}_is_another_engine", [
            ("yes", host, p.plant(host, {path: p.text(host, path) + "# planted\n"}), none, ["no completed upgrade-snapshots run", f"another engine: {path} differ"])]
    for crate in ("fbx-io", "fbx-api"):
        path = f"crates/{crate}/migrations/V999__planted.sql"
        yield f"a_new_migration_of_{crate}_is_another_engine", [("yes", host, p.plant(host, {path: "SELECT 1;\n"}), none, [f"another engine: {path} differ"])]
    for path, text in ((".gitattributes", "crates/fbx-io/migrations/*.sql text eol=crlf\n"), ("check/.gitattributes", "crates/** text eol=crlf\n*.json text eol=crlf\n"),
                       ("newtool/run.sh", "#!/bin/sh\n"), (".cargo/config.toml", "[build]\nrustflags = [\"-Cdebug-assertions\"]\n"),
                       ("rust-toolchain", "1.90.0\n"), (".gitmodules", "[submodule \"x\"]\n")):
        yield f"a_new_{path}_is_another_engine", [("yes", host, p.plant(host, {path: text}), none, [f"another engine: {path} differ"])]
    compose = p.text(host, "deploy/compose.yaml")
    context = p.plant(host, {"deploy/compose.yaml": compose.replace("snapshot: ./snapshot", "snapshot: ../check/page_e2e", 1)})
    yield "a_build_context_in_a_tooling_folder_is_the_engine", [
        ("yes", context, p.touched(context, "check/page_e2e/routes.py"), none, ["another engine: check/page_e2e/routes.py differ"])]
    source, build = "crates/fbx-server/src/lib.rs", p.text(host, "Dockerfile")
    child, reader = "crates/fbx-server/tests/planted/child.rs", "crates/fbx-io/build.rs"
    for name, reads, path in (
            ("a_build_context_that_is_a_variables_default", {"deploy/compose.yaml": compose.replace("snapshot: ./snapshot", "snapshot: ${SNAP:-../check/page_e2e}", 1)}, "check/page_e2e/routes.py"),
            ("a_build_context_behind_a_second_extends", {"deploy/compose.yaml": compose + "x-one:\n  file: ../check/one.compose.yaml\n", "check/one.compose.yaml": "file: two.compose.yaml\n",
                                                         "check/two.compose.yaml": "context: ./page_e2e\n"}, "check/page_e2e/routes.py"),
            ("a_child_module_of_a_tests_file_the_source_includes", {source: p.text(host, source) + '#[path = "../tests/planted/mod.rs"]\nmod planted;\n',
                                                                    "crates/fbx-server/tests/planted/mod.rs": "mod child;\n", child: "\n"}, child),
            ("a_tests_folder_a_build_script_reads", {reader: p.text(host, reader) + 'const T: &str = "tests";\n'}, "crates/fbx-io/tests/db.rs")):
        both = p.plant(host, reads)
        yield f"{name}_is_the_engine", [("yes", both, p.touched(both, path), none, [f"another engine: {path} differ"])]
    for name, broken, said in (
            ("an_unreadable_lock", {"Cargo.lock": "not a lock [\n"}, "Cargo.lock or a crate's Cargo.toml cannot be read"),
            ("a_crate_the_lock_does_not_place", {"crates/fbx-new/Cargo.toml": "[package]\nname = \"fbx-new\"\n"}, "do not place"),
            ("a_file_included_by_a_computed_name", {source: p.text(host, source) + "const X: &str = include_str!(concat!(\"a\", \"b\"));\n"}, source),
            ("an_image_that_copies_the_whole_tree", {"Dockerfile": build + "COPY . /all\n"}, "Dockerfile"),
            ("an_image_that_copies_the_whole_tree_on_a_second_line", {"Dockerfile": build + "COPY \\\n  . /all\n"}, "Dockerfile"),
            ("an_image_that_copies_in_lower_case", {"Dockerfile": build + "copy . /all\n"}, "Dockerfile"),
            ("an_image_that_mounts_the_tree", {"Dockerfile": build + "RUN --mount=type=bind,target=/all true\n"}, "Dockerfile"),
            ("an_image_that_builds_two_packages", {"Dockerfile": build.replace(" -p fbx-api ", " -p fbx-api -p fbx-verifier ")}, "Dockerfile")):
        both = p.plant(host, broken)
        yield f"{name}_is_not_the_same_engine", [("yes", both, p.touched(both, "README.md"), none, ["cannot be compared", said])]
    yield "a_host_release_this_clone_does_not_have_is_not_the_same_engine", [("yes", ELSEWHERE, page, none, ["cannot be compared"])]
    later = p.touched(page, "deploy/front/site/app.js")
    for name, target, red in (("a_red_covering_run", page, green_on(77, page, conclusion="failure", job="failure")),
                              ("a_covering_run_with_a_red_job", page, green_on(77, page, job="failure")),
                              ("a_red_run_on_the_candidate_that_ended_40_h_ago", page, green_on(77, page, ended=STALE, conclusion="failure", job="failure")),
                              ("a_red_run_before_a_page_change", later, green_on(77, page, conclusion="failure", job="failure")),
                              ("a_covering_run_that_names_no_release", page, green_on(77, page, upgrade_from=[])),
                              ("a_covering_run_from_the_future", page, green_on(77, page, ended=FUTURE))):
        yield f"{name}_blocks_even_on_the_same_engine", [allowed, ("yes", host, target, covered_by(red), ["run 77"])]
    bare = {"name": "upgrade-snapshots", "conclusion": "cancelled", "runner_id": 0, "runner_name": "", "steps": []}
    ran = {**bare, "runner_id": 32, "runner_name": "fbx-exchange-dl380-2-x2", "steps": [{"name": "Set up job", "conclusion": "success"}]}

    def cancelled(answer, conclusion="cancelled", attempt=1, sha=page, more=()):
        return covered_by((snapshot_run(77, sha, conclusion=conclusion, ended=FRESHER, attempt=attempt), {} if answer is None else {77: answer}, {}), *more)

    queued, docs = cancelled({"total_count": 0, "jobs": []}), p.touched(host, "README.md")
    over = ("no", host, page, queued, same[1:])
    yield "a_run_cancelled_before_its_job_started_is_passed_over", [over, ("no", host, page, cancelled({"total_count": 1, "jobs": [bare]}), same[1:])]
    yield "a_run_cancelled_before_its_job_started_does_not_void_an_older_green_one", [
        ("no", host, docs, cancelled({"total_count": 0, "jobs": []}, sha=docs, more=[green_on(70, host)]), ["run 70", f"upgraded from {host}"])]
    for name, answer in (("a_run_cancelled_after_its_job_started", cancelled({"total_count": 1, "jobs": [ran]})),
                         ("a_cancelled_run_whose_job_had_a_runner_and_no_step", cancelled({"total_count": 1, "jobs": [{**ran, "steps": []}]})),
                         ("a_cancelled_run_whose_jobs_cannot_be_read", cancelled(None)),
                         ("a_cancelled_run_whose_jobs_do_not_add_up", cancelled({"total_count": 1, "jobs": []})),
                         ("a_cancelled_run_whose_job_shows_no_steps_field", cancelled({"total_count": 1, "jobs": [{k: v for k, v in bare.items() if k != "steps"}]})),
                         ("a_rerun_cancelled_before_its_job_started", cancelled({"total_count": 0, "jobs": []}, attempt=2)),
                         ("a_failed_run_with_no_job", cancelled({"total_count": 0, "jobs": []}, conclusion="failure"))):
        yield f"{name}_still_blocks", [over, ("yes", host, page, answer, ["run 77"])]
    red = green_on(77, page, conclusion="failure", job="failure")
    yield "a_newer_green_run_on_the_same_engine_ends_the_block_of_a_red_one", [
        ("no", host, later, covered_by(red, green_on(78, p.touched(page, "README.md", "deploy/front/Dockerfile"), ended=FRESHER)), same[1:])]
    old_red = green_on(77, host, conclusion="failure", job="failure")
    yield "only_a_green_run_of_this_workflow_ends_the_block_of_a_red_one", [
        ("yes", host, later, covered_by(red, green_on(78, host, ended=FRESHER)), ["run 77"]), ("yes", host, later, covered_by(old_red), ["run 77"]),
        ("no", host, later, covered_by(old_red, green_on(78, page, ended=FRESHER)), same[1:])]
    yield "a_stale_green_run_does_not_stop_the_same_engine", [("no", host, page, covered_by(green_on(79, host, ended=STALE)), ["36 h", *same[1:]])]
    other = p.touched(host, "crates/fbx-server/src/lib.rs")
    twin, own = p.touched(other, "README.md"), green_on(81, other)
    moved = green_on(81, page, upgrade_from=other)
    yield "a_twins_red_does_not_stop_a_rollout_with_its_own_green", [
        *(("no", host, other, covered_by(own, green_on(82, twin, ended=FRESHER, conclusion=c, job=c)), ["run 81", f"upgraded from {host}"]) for c in ("failure", "cancelled")),
        ("no", host, page, covered_by(moved, green_on(82, p.touched(page, "README.md"), ended=FRESHER, conclusion="failure")), same[1:])]
    yield "a_later_merge_this_clone_does_not_have_does_not_stop_a_rollout_with_its_own_green", [
        ("no", host, other, covered_by(own, green_on(82, ELSEWHERE, ended=ended)), ["run 81"]) for ended in (FRESHER, FUTURE)]
    yield "two_reds_are_not_cleared_by_a_twins_green", [
        ("yes", host, sha, covered_by(*(green_on(n, sha, ended=ended, conclusion="failure", job="failure", event=event) for n, event in ((83, "push"), (84, "workflow_dispatch"))),
                                      green_on(85, p.touched(sha, "README.md"), ended=FRESHER)), [sha, "failure"]) for sha in (other, page) for ended in (FRESH, STALE)]
    yield "an_older_twin_ending_red_does_not_undo_the_heads_green", [
        ("no", host, twin, covered_by(green_on(86, other, ended=FRESHER, conclusion="failure", job="failure"), green_on(87, twin)), ["run 87"])]
    yield "a_green_run_from_another_release_does_not_stop_the_same_engine", [("no", host, page, covered_by(green_on(80, page, upgrade_from=other)), [other, *same[1:]])]


def engine_gate(p):
    target = p.touched(p.base, "deploy/front/site/app.css")
    answer = answers(recorded_with(full_run(1, target)), {1: jobs(1, target)}, {(target, target): compare("identical")}, target=target, snapshots=([], {}, {}))
    for host, want in ((p.base, "yes"), (None, "no"), (p.base[:12], "no"), (p.touched(p.base, "crates/fbx-core/src/lib.rs"), "no"), (ELSEWHERE, "no")):
        yield want, target, answer, {} if host is None else {"FBX_PILOT_RELEASE": host}


def gate_cases(p):
    base = p.base
    other = p.touched(base, "crates/fbx-server/src/lib.rs")
    for what, want, target, release, env in (
            ("a docs-only change, no host release given, so the run's release is not compared", "yes", p.touched(base, "README.md"), other, {}),
            ("a page-only change", "no", p.touched(base, "deploy/front/site/app.css"), RELEASE, {}),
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
        for what, event, green, want in (("a pull request run with both page jobs green", "pull_request", ("page-main", "page-funds"), "yes"),
                                         ("a pull request run with the walk alone", "pull_request", ("page-walk",), "no"),
                                         ("a push run with the walk green", "push", ("page-walk",), "yes"),
                                         ("a manual run with the walk green", "workflow_dispatch", ("page-walk",), "yes"),
                                         ("a nightly run with every page job green", "schedule", ("page-walk", "page-main", "page-funds"), "no"),
                                         ("a push run with the walk skipped", "push", (), "no")):
            total += 1
            kept = ev.ancestor, ev.page_runs, ev.job_inputs, ev.job_ends
            ev.ancestor, ev.job_inputs = lambda a, b: True, lambda sha: {}
            ev.page_runs = lambda target: [{"id": 5, "event": event, "head_sha": target, "conclusion": "success"}]
            ev.job_ends = lambda r: {j: "success" if j in green else "skipped" for j in ("page-walk", "page-main", "page-funds")}
            got = ev.page_verdict(TARGET, [("exchange", TARGET), ("page", TARGET)])
            ev.ancestor, ev.page_runs, ev.job_inputs, ev.job_ends = kept
            if got[0] != want:
                fails += 1
                print(f"FAIL page evidence, {what}: {got}, want {want}")
        OLD_EXCHANGE, OLD_PAGE, OLD_STACK = "a" * 40, "b" * 40, "c" * 40
        SHIPPED_THEN = ["deploy/aws/pilot-visitors.py", "check/fbx_request.py", "deploy/aws/pilot-release", "deploy/aws/compose.pilot.yaml"]
        INERT_NOW = [".github/workflows/ci.yml", "check/clearing_cases.py", "check/pilot_ops_report_selftest.py", "check/pilot_visitors_selftest.py",
                     "check/site_faq.py", "deploy/aws/pilot-ops.sh", "specs/001zzl-more-markets.md", "docs/pilot-runbook.md"]
        PAGE_CHANGE = ["deploy/front/site/app.js", "check/page_e2e/outage_browser.py"]
        for what, since_exchange, since_stack, since_page, want in (
                ("shipped files an earlier stack rollout already put on the host, in the range since the exchange's commit, beside a page-only change",
                 SHIPPED_THEN + INERT_NOW + PAGE_CHANGE, INERT_NOW + PAGE_CHANGE, PAGE_CHANGE, "yes"),
                ("the same with the page's own commit newer", SHIPPED_THEN + INERT_NOW + PAGE_CHANGE, INERT_NOW + PAGE_CHANGE, ["deploy/front/site/app.css"], "yes"),
                ("a crate changed since the exchange's commit", ["crates/fbx-core/src/lib.rs"] + PAGE_CHANGE, PAGE_CHANGE, PAGE_CHANGE, "full"),
                ("the exchange's Dockerfile changed since the exchange's commit", ["Dockerfile"], PAGE_CHANGE, PAGE_CHANGE, "full"),
                ("the exchange's binary check changed since the exchange's commit", ["check/production_binary.sh"], PAGE_CHANGE, PAGE_CHANGE, "full"),
                ("a front file that is not a page file changed since the page's commit", INERT_NOW, INERT_NOW, ["deploy/front/Caddyfile"], "full"),
                ("the visitor counter script changed since the last stack rollout", INERT_NOW, INERT_NOW + ["deploy/aws/pilot-visitors.py"] + PAGE_CHANGE, PAGE_CHANGE, "full"),
                ("the request helper the host runs changed since the last stack rollout", INERT_NOW, ["check/fbx_request.py"] + PAGE_CHANGE, PAGE_CHANGE, "full"),
                ("the release pointer changed since the last stack rollout", INERT_NOW, ["deploy/aws/pilot-release"] + PAGE_CHANGE, PAGE_CHANGE, "full")):
            total += 1
            kept = ev.ancestor, ev.page_runs, ev.job_inputs, ev.job_ends, ev.changed
            ev.ancestor, ev.job_inputs = lambda a, b: True, lambda sha: {}
            ev.page_runs = lambda target: [{"id": 5, "event": "push", "head_sha": target, "conclusion": "success"}]
            ev.job_ends = lambda r: {"page-walk": "success"}
            ev.changed = lambda a, b, since={OLD_EXCHANGE: since_exchange, OLD_PAGE: since_page, OLD_STACK: since_stack}: (since[a], None)
            got = ev.page_verdict(TARGET, [("exchange", OLD_EXCHANGE), ("page", OLD_PAGE), ("stack", OLD_STACK)])
            ev.ancestor, ev.page_runs, ev.job_inputs, ev.job_ends, ev.changed = kept
            if got[0] != want:
                fails += 1
                print(f"FAIL page_verdict_judges_the_exchange_by_its_image_inputs_the_page_by_its_files_and_the_host_files_since_the_last_stack_rollout, {what}: {got}, want {want}")
        total += 1
        play = "\n".join(f.read_text() for f in sorted((HERE.parent / "deploy" / "aws" / "ansible").glob("*.yml")))
        shipped = sorted(f.relative_to(HERE.parent).as_posix() for f in (HERE.parent / "deploy" / "aws").iterdir() if f.is_file() and f.name in play)
        shipped += ["check/fbx_request.py", "check/production_binary.sh", "deploy/aws/ansible/pilot.yml", "deploy/aws/rollout/host/page.sh", "deploy/aws/rollout/tasks.json",
                    "deploy/aws/pilot-settings.json", "deploy/aws/pilot-release", "deploy/front/Caddyfile", "crates/fbx-core/src/lib.rs", "Dockerfile", "deploy/compose.yaml"]
        inert_shipped = [n for n in shipped if ev.inert(n)]
        if inert_shipped:
            fails += 1
            print(f"FAIL no_path_the_play_or_the_images_ship_is_inert: {inert_shipped}")
        total += 1
        wanted = [".github/workflows/ci.yml", "check/site_faq.py", "check/page_e2e/outage_browser.py", "specs/001zzl-more-markets.md", "docs/pilot-runbook.md",
                  "README.md", "deploy/aws/pilot-ops.sh", "deploy/aws/auto-deploy.sh", "deploy/aws/page-release.sh"]
        not_inert = [n for n in wanted if not ev.inert(n)]
        if not_inert:
            fails += 1
            print(f"FAIL ci_check_spec_doc_and_operator_paths_are_inert: {not_inert}")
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
        for name, steps in engine_cases(p):
            total += 1
            wrong = [f"{got}, want {want} naming {named}: {text[-500:]}" for want, source, target, answer, named in steps
                     for got, text in [decide(tree, source, target, answer)] if got != want or not all(n in text for n in named)]
            if wrong:
                fails += 1
                print(f"FAIL {name}: {'; '.join(wrong)}")
        for want, target, answer, env in engine_gate(p):
            total += 1
            r = run(tmp, answer, [target], script=p.script, extra=env)
            if {"yes": 0, "no": 1}[want] != r.returncode or not r.stdout.startswith(f"{want}: "):
                fails += 1
                print(f"FAIL the_gate_uses_the_same_engine_only_with_a_named_host, {env}: exit {r.returncode}, want {want}: {r.stdout.strip()[-400:]} {r.stderr.strip()[-400:]}")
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
          f"with only docs and page paths changed since, and whose newest upgrade-snapshots run on a commit with the same snapshot inputs digest is green and ended within 36 h; needs-snapshots says no only then, and only when the host runs the release that run upgraded from or one with the same inputs, or when no run is usable, none on the candidate's engine is red and the host's release holds the same engine, which the gate asks only with FBX_PILOT_RELEASE; yes otherwise, and fails on a broken API answer, a missing commit or bad arguments ({total} cases, recorded API answers, planted commits on this checkout's HEAD)")


if __name__ == "__main__":
    main()
