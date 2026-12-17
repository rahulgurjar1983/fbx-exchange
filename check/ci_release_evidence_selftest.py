import copy
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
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


def snapshot_run(run_id, sha, conclusion="success", created="2026-12-04T09:41:00Z", event="schedule", branch="main"):
    run = full_run(run_id, sha, conclusion, created, event, branch)
    run.update({"name": "upgrade-snapshots", "path": ".github/workflows/upgrade-snapshots.yml"})
    return run


def snapshot_jobs(run_id, sha, conclusion="success"):
    job = dict(RECORDED_JOBS["jobs"][0], id=950, run_id=run_id, name="upgrade-snapshots", head_sha=sha, conclusion=conclusion)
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
    out[f"{REPO}/compare/{target}...main"] = compare("ahead" if on_main is True else on_main)
    for (base, head), answer in [*snap_compares.items(), *compares.items()]:
        out[f"{REPO}/compare/{base}...{head}"] = answer
    return out


def full_on_target(snapshots):
    return answers(recorded_with(full_run(1, TARGET)), {1: jobs(1, TARGET)}, {(TARGET, TARGET): compare("identical")}, snapshots=snapshots)


def snapshots_since(files, sha=EARLIER):
    return [snapshot_run(61, sha)], {61: snapshot_jobs(61, sha)}, {(sha, TARGET): compare("ahead", files)}


def recorded_with(*extra):
    return [*extra, *copy.deepcopy(RECORDED_RUNS["workflow_runs"])]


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
    yield "only push and pull request runs, no FULL run", "no", answers(recorded_with(), {}, {})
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
    yield "a green upgrade-snapshots run on an ancestor with no journal or snapshot format path changed since", "yes", full_on_target(
        snapshots_since([("crates/fbx-api/src/http.rs", None), ("crates/fbx-server/README.md", None), ("deploy/aws/main.tf", None)]))
    for path in ("crates/fbx-journal/src/record.rs", "crates/fbx-server/src/encoding4.rs", "crates/fbx-server/src/encoding4/tests.rs",
                 "crates/fbx-server/src/ledgers.rs", "crates/fbx-io/src/store.rs", "crates/fbx-budget/src/lib.rs", "Cargo.lock"):
        yield f"a green upgrade-snapshots run on an ancestor with {path} changed since", "no", full_on_target(snapshots_since([(path, None)]))
    yield "a rename out of the snapshot code into specs since the upgrade-snapshots run", "no", full_on_target(
        snapshots_since([("specs/snapshot.rs", "crates/fbx-server/src/snapshot.rs")]))
    yield "300 docs files since the upgrade-snapshots run, the compare API's cap", "no", full_on_target(
        snapshots_since([(f"specs/many/{i}.md", None) for i in range(300)]))
    yield "the latest upgrade-snapshots run on an ancestor failed, an older one was green", "no", full_on_target((
        [snapshot_run(62, EARLIER, conclusion="failure", created="2026-12-05T09:41:00Z"), snapshot_run(63, OLDER)],
        {62: snapshot_jobs(62, EARLIER, "failure"), 63: snapshot_jobs(63, OLDER)},
        {(EARLIER, TARGET): compare("ahead"), (OLDER, TARGET): compare("ahead")}))
    yield "an upgrade-snapshots run that was cancelled", "no", full_on_target((
        [snapshot_run(64, TARGET, conclusion="cancelled")], {64: snapshot_jobs(64, TARGET, "cancelled")}, {}))
    yield "an upgrade-snapshots run whose job was skipped", "no", full_on_target((
        [snapshot_run(65, TARGET)], {65: snapshot_jobs(65, TARGET, "skipped")}, {}))
    yield "an upgrade-snapshots run on a branch other than main", "no", full_on_target((
        [snapshot_run(66, TARGET, branch="ci/risk-selected-jobs")], {66: snapshot_jobs(66, TARGET)}, {}))
    yield "an upgrade-snapshots run started by a push", "no", full_on_target((
        [snapshot_run(67, TARGET, event="push")], {67: snapshot_jobs(67, TARGET)}, {}))
    yield "a newer upgrade-snapshots run on a commit that is not an ancestor is passed over", "yes", full_on_target((
        [snapshot_run(68, ELSEWHERE, created="2026-12-06T09:41:00Z"), snapshot_run(69, TARGET)],
        {68: snapshot_jobs(68, ELSEWHERE), 69: snapshot_jobs(69, TARGET)}, {(ELSEWHERE, TARGET): compare("diverged")}))
    yield "upgrade-snapshots runs only on commits that are not ancestors", "no", full_on_target((
        [snapshot_run(68, ELSEWHERE)], {68: snapshot_jobs(68, ELSEWHERE)}, {(ELSEWHERE, TARGET): compare("behind")}))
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


def run(tmp, answer, args):
    path = Path(tmp) / "answers.json"
    path.write_text(json.dumps(answer))
    env = dict(os.environ, FAKE_GH_ANSWERS=str(path), PATH=f"{tmp}/bin:{os.environ['PATH']}")
    return subprocess.run([str(SCRIPT), *args], capture_output=True, text=True, env=env, timeout=120)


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
        for args in ([], [TARGET[:12]], ["main"], [TARGET, TARGET]):
            total += 1
            r = run(tmp, {}, args)
            if r.returncode != 2:
                fails += 1
                print(f"FAIL the arguments {args} exited {r.returncode}, not 2")
    if fails:
        sys.exit(f"{fails} of {total} cases failed")
    print(f"PASS: ci_release_evidence.sh says yes only for a target on main whose latest FULL run on it or an ancestor is green in every FULL job, "
          f"with only docs and page paths changed since, and whose latest upgrade-snapshots run on it or an ancestor is green with no journal or snapshot format path changed since, no otherwise, and fails on a broken API answer or bad arguments ({total} cases, recorded API answers)")


if __name__ == "__main__":
    main()
