import json
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ci_classes

REPO = "repos/{owner}/{repo}"
FULL_EVENTS = {"schedule", "workflow_dispatch"}
ALWAYS = ["changes", "docs", "ci-gate"]
FOLLOWERS = {"docs", "page"}
PAGE_JOBS = ("page-main", "page-funds")
PAGE_FILES = {f"deploy/front/site/{f}" for f in ("index.html", "app.js", "app.css", "icon.svg", "logo.svg", "logo-dark.svg", "logo-mono.svg", "vendor/qrcode.js")}
PAGE_INERT = re.compile(r"README\.md|specs/[A-Za-z0-9._-]+\.md|check/page_e2e/[a-z0-9_]+\.py")
JOB_ROOT = {"crates", "Cargo.lock", "Cargo.toml", "Dockerfile", ".dockerignore", "rust-toolchain.toml"}
JOB_DEPLOY_SKIP = {"aws", "pilot", "pilot-cert", "staging", "recovery"}
JOB_CHECK = ("page_", "front_fingerprint", "openapi_check", "try_page", "kratos_flows", "fbx_request", "ci_slot", "ci_tools", "ci_cleanup")
COMPARE_FILES_CAP = 300
SNAPSHOTS = "upgrade-snapshots"
FORMAT_PATHS = ["Cargo.lock", "crates/fbx-budget/src/lib.rs", "crates/fbx-io/src", "crates/fbx-journal", "crates/fbx-server/src"]
SHA = re.compile(r"[0-9a-f]{40}")


class ApiError(Exception):
    pass


def api(endpoint):
    try:
        r = subprocess.run(["gh", "api", endpoint], capture_output=True, text=True, timeout=120, check=False)
    except (OSError, subprocess.TimeoutExpired) as e:
        raise ApiError(f"gh api {endpoint}: {e}") from e
    if r.returncode != 0:
        raise ApiError(f"gh api {endpoint} exited {r.returncode}: {r.stderr.strip()[-500:]}")
    try:
        return json.loads(r.stdout)
    except json.JSONDecodeError as e:
        raise ApiError(f"gh api {endpoint} gave no JSON: {e}") from e


def ancestor(base, head):
    status = api(f"{REPO}/compare/{base}...{head}").get("status")
    if status not in ("identical", "ahead", "behind", "diverged"):
        raise ApiError(f"compare {base}...{head} has status {status!r}")
    return status in ("identical", "ahead")


def completed(workflow):
    runs = api(f"{REPO}/actions/workflows/{workflow}/runs?branch=main&status=completed&per_page=100").get("workflow_runs")
    if not isinstance(runs, list):
        raise ApiError(f"the {workflow} runs answer has no workflow_runs list")
    return sorted((r for r in runs if r.get("event") in FULL_EVENTS and r.get("head_branch") == "main"
                   and r.get("path") == f".github/workflows/{workflow}"), key=lambda r: r["created_at"], reverse=True)


def latest_on(runs, target):
    return next((r for r in runs if SHA.fullmatch(str(r.get("head_sha"))) and ancestor(r["head_sha"], target)), None)


def job_ends(run):
    jobs = api(f"{REPO}/actions/runs/{run['id']}/jobs?per_page=100").get("jobs")
    if not isinstance(jobs, list):
        raise ApiError(f"run {run['id']}'s jobs answer has no jobs list")
    return {j.get("name"): j.get("conclusion") for j in jobs}


def changed(evidence, target):
    compare = api(f"{REPO}/compare/{evidence}...{target}")
    files = compare.get("files")
    if not isinstance(files, list):
        raise ApiError(f"compare {evidence}...{target} has no files list")
    if len(files) >= COMPARE_FILES_CAP:
        return None, f"{len(files)} files changed since, at or over the compare API's cap of {COMPARE_FILES_CAP}, so not every path can be classed"
    return sorted({f["filename"] for f in files} | {f["previous_filename"] for f in files if f.get("previous_filename")}), None


def formats(name):
    return any(name == p or name.startswith(p + "/") for p in FORMAT_PATHS)


def snapshot_verdict(target):
    runs = completed(f"{SNAPSHOTS}.yml")
    if not runs:
        return False, [f"no completed {SNAPSHOTS} run (schedule or workflow_dispatch) on main among the last 100 completed runs"]
    run = latest_on(runs, target)
    if run is None:
        return False, [f"none of the {len(runs)} completed {SNAPSHOTS} runs is on {target} or an ancestor of it"]
    why = [f"the latest {SNAPSHOTS} run on {target} or an ancestor is run {run['id']} on {run['head_sha']}"]
    if run.get("conclusion") != "success":
        return False, why + [f"it ended {run.get('conclusion')!r}, not success; an older green run does not count"]
    ended = job_ends(run).get(SNAPSHOTS)
    if ended != "success":
        return False, why + [f"its {SNAPSHOTS} job ended {ended!r}, not success"]
    if run["head_sha"] == target:
        return True, why + [f"its {SNAPSHOTS} job succeeded on the target"]
    names, cap = changed(run["head_sha"], target)
    if names is None:
        return False, why + [cap]
    moved = [n for n in names if formats(n)]
    if moved:
        return False, why + [f"since {run['head_sha']}, {len(moved)} journal or snapshot format path(s) changed: {', '.join(moved[:20])}"]
    return True, why + [f"since {run['head_sha']}, {len(names)} changed path(s), none a journal or snapshot format path"]


def full_verdict(target):
    classes, paths = ci_classes.load()
    required = sorted(set(ALWAYS) | set(classes[ci_classes.FULL]))
    if not ancestor(target, "main"):
        return False, [f"{target} is not on main"]
    full = completed("ci.yml")
    if not full:
        return False, ["no completed FULL run (schedule or workflow_dispatch) of ci.yml on main among the last 100 completed runs"]
    run = latest_on(full, target)
    if run is None:
        return False, [f"none of the {len(full)} completed FULL runs is on {target} or an ancestor of it"]
    evidence, why = run["head_sha"], [f"the latest FULL run on {target} or an ancestor is run {run['id']} on {run['head_sha']}"]
    if run.get("conclusion") != "success":
        return False, why + [f"it ended {run.get('conclusion')!r}, not success; an older green run does not count"]
    ended = job_ends(run)
    missing = [name for name in required if name not in ended]
    not_green = sorted(f"{name} {c}" for name, c in ended.items() if c != "success")
    if missing or not_green:
        return False, why + [f"it is not a whole FULL run: missing jobs {missing}, jobs not green {not_green}"]
    why.append(f"all {len(required)} jobs of the FULL class succeeded")
    if evidence == target:
        return True, why
    names, cap = changed(evidence, target)
    if names is None:
        return False, why + [cap]
    above = sorted(f"{n} ({ci_classes.classify(n, paths)[0]})" for n in names if ci_classes.classify(n, paths)[0] not in FOLLOWERS)
    if above:
        return False, why + [f"since {evidence}, {len(above)} changed path(s) are above the docs and page classes: {', '.join(above[:20])}"]
    return True, why + [f"since {evidence}, {len(names)} changed path(s), all in the docs or page class"]


def verdict(target):
    ok, why = full_verdict(target)
    if not ok:
        return ok, why
    ok, more = snapshot_verdict(target)
    return ok, why + more


def listing(path, sha):
    entries = api(f"{REPO}/contents{'/' + path if path else ''}?ref={sha}")
    if not isinstance(entries, list) or not all(isinstance(e, dict) and isinstance(e.get("name"), str) and isinstance(e.get("sha"), str) for e in entries):
        raise ApiError(f"the listing of {path or 'the root'} at {sha} is not a list of named entries")
    return {e["name"]: e["sha"] for e in entries}


def job_inputs(sha):
    found = {n: s for n, s in listing("", sha).items() if n in JOB_ROOT}
    found.update({f"deploy/{n}": s for n, s in listing("deploy", sha).items() if n not in JOB_DEPLOY_SKIP})
    found.update({f"check/{n}": s for n, s in listing("check", sha).items() if n.startswith(JOB_CHECK)})
    return found


def page_only(name):
    return name in PAGE_FILES or bool(PAGE_INERT.fullmatch(name))


def page_runs(target):
    pulls = api(f"{REPO}/commits/{target}/pulls")
    if not isinstance(pulls, list):
        raise ApiError(f"the pull requests answer for {target} is not a list")
    runs = []
    for head in [p["head"]["sha"] for p in pulls if p.get("merge_commit_sha") == target and p.get("merged_at")]:
        found = api(f"{REPO}/actions/workflows/ci.yml/runs?head_sha={head}&event=pull_request&status=completed&per_page=100").get("workflow_runs")
        if not isinstance(found, list):
            raise ApiError(f"the pull request runs answer for {head} has no workflow_runs list")
        runs += sorted((r for r in found if r.get("head_sha") == head and r.get("event") == "pull_request"
                        and r.get("path") == ".github/workflows/ci.yml"), key=lambda r: r["created_at"], reverse=True)[:1]
    return runs + [r for r in completed("ci.yml") if r.get("head_sha") == target][:1]


def page_verdict(target, running):
    if not ancestor(target, "main"):
        return "no", [f"{target} is not on main"]
    why = []
    for name, sha in running:
        if not ancestor(sha, target):
            return "full", [f"the pilot's {name} runs {sha}, which is not {target} or an ancestor of it"]
        names, cap = ([], None) if sha == target else changed(sha, target)
        if names is None:
            return "full", [cap]
        above = sorted(n for n in names if not page_only(n))
        if above:
            return "full", [f"since {sha}, which the pilot's {name} runs, {len(above)} changed path(s) are not files a page release may change: {', '.join(above[:20])}"]
        why.append(f"since {sha}, which the pilot's {name} runs, {len(names)} changed path(s), all files a page release may change")
    want = job_inputs(target)
    for run in page_runs(target):
        said = f"ci.yml run {run['id']} ({run.get('event')}) on {run.get('head_sha')}"
        if run.get("conclusion") != "success":
            why.append(f"{said} ended {run.get('conclusion')!r}, not success")
            continue
        ended = job_ends(run)
        not_green = [f"{j} {ended.get(j)}" for j in PAGE_JOBS if ended.get(j) != "success"]
        if not_green:
            why.append(f"{said} did not pass the page jobs: {', '.join(not_green)}")
            continue
        tested = job_inputs(run["head_sha"])
        other = sorted(k for k in set(tested) | set(want) if tested.get(k) != want.get(k))
        if other:
            why.append(f"{said} tested other page job inputs than {target}: {', '.join(other[:20])}")
            continue
        return "yes", why + [f"{said} passed {' and '.join(PAGE_JOBS)} on the same page job inputs as {target} (crates, the Rust build files, deploy/ but aws, pilot, pilot-cert, staging and recovery, and the page checks)"]
    return "no", why + [f"neither the pull request that made {target} nor a FULL run on it passed {' and '.join(PAGE_JOBS)} on the page job inputs {target} holds; start a FULL run on it (docs/pilot-runbook.md)"]


def main():
    args = sys.argv[1:]
    if len(args) == 4 and args[0] == "page" and all(SHA.fullmatch(a) for a in args[1:]):
        try:
            said, why = page_verdict(args[1], [("exchange", args[2]), ("page", args[3])])
        except (ApiError, ci_classes.TableError, KeyError, TypeError, AttributeError) as e:
            print(f"FAIL: the page evidence could not be read: {e}", file=sys.stderr)
            sys.exit(2)
        print(f"{said}: " + "; ".join(why))
        sys.exit({"yes": 0, "no": 1, "full": 3}[said])
    if len(args) != 1 or not SHA.fullmatch(args[0]):
        print("usage: ci_release_evidence.sh <40-hex commit sha> | ci_release_evidence.sh page <commit> <exchange's commit> <page's commit>", file=sys.stderr)
        sys.exit(2)
    try:
        ok, why = verdict(args[0])
    except (ApiError, ci_classes.TableError, KeyError, TypeError, AttributeError) as e:
        print(f"FAIL: the evidence could not be read: {e}", file=sys.stderr)
        sys.exit(2)
    print(("yes: " if ok else "no: ") + "; ".join(why))
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
