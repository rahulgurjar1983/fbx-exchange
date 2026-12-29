import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
WORKFLOW = HERE.parent / ".github" / "workflows" / "nightly-report.yml"
TITLE = "nightly CI is red on main"
ON = {"workflow_run": {"workflows": ["ci"], "types": ["completed"], "branches": ["main"]}}
JOB = {"if": "github.event.workflow_run.event == 'schedule' && github.event.workflow_run.head_repository.full_name == github.repository",
       "runs-on": "ubuntu-24.04", "timeout-minutes": 5, "permissions": {"actions": "read", "contents": "read", "issues": "write"}}
FAKE = """#!/usr/bin/env python3
import json, os, sys
a = sys.argv[1:]
state = json.load(open(os.environ["FAKE"]))
if a[0] == "api":
    key = "jobs" if "/jobs?" in a[1] else "run"
    if state[key] is None:
        sys.exit("gh: HTTP 502")
    print(json.dumps(state[key]))
elif a[:2] == ["issue", "list"]:
    print(json.dumps(state["issues"]))
else:
    open(os.environ["FAKE"] + ".calls", "a").write(json.dumps(a) + "\\n")
"""


def report(tmp, jobs, issues=(), conclusion="success", total=None, run_id="7"):
    work = Path(tempfile.mkdtemp(dir=tmp))
    (work / "gh").write_text(FAKE)
    (work / "gh").chmod(0o755)
    listed = None if jobs is None else {"total_count": len(jobs) if total is None else total,
                                        "jobs": [{"name": n, "conclusion": c, "html_url": f"https://x.invalid/{n}"} for n, c in jobs]}
    (work / "state").write_text(json.dumps({"run": {"conclusion": conclusion, "html_url": "https://x.invalid/run", "head_sha": "a" * 40}, "jobs": listed, "issues": list(issues)}))
    env = dict(os.environ, PATH=f"{work}:{os.environ['PATH']}", FAKE=str(work / "state"), FBX_NIGHTLY_RUN=run_id)
    r = subprocess.run([sys.executable, "-I", str(HERE / "nightly_report.py")], capture_output=True, text=True, env=env, check=False)
    calls = work / "state.calls"
    return r.returncode, [json.loads(l) for l in calls.read_text().splitlines()] if calls.exists() else []


def workflow_problems(text):
    w = yaml.safe_load(text)
    job = dict(w["jobs"].get("nightly-report") or {})
    steps = job.pop("steps", [])
    runs = [s.get("run") for s in steps if "run" in s]
    uses = [str(s.get("uses")).partition("@")[0] for s in steps if "uses" in s]
    held = {"on": w.get("on", w.get(True)) == ON, "top permissions": w.get("permissions") == {}, "one job": list(w["jobs"]) == ["nightly-report"], "job": job == JOB,
            "steps": runs == ["python3 -I check/nightly_report.py"] and uses == ["actions/checkout"]}
    return [k for k, ok in held.items() if not ok]


def main():
    green, red = [("check (fbx-core)", "success")], [("check (fbx-core)", "success"), ("deploy-play", "failure"), ("page-funds", "cancelled")]
    open_issue = [{"number": 3, "title": "another"}, {"number": 5, "title": TITLE}]
    fails = []
    with tempfile.TemporaryDirectory() as tmp:
        def expect(what, got, code, verbs):
            if (got[0], [c[:3] if c[1] != "create" else c[:2] for c in got[1]]) != (code, verbs):
                fails.append(f"{what}: {got}")
        opened = report(tmp, red, conclusion="failure")
        expect("a red run opens one issue", opened, 0, [["issue", "create"]])
        body = opened[1][0][-1] if opened[1] else ""
        if "deploy-play: failure" not in body or "page-funds: cancelled" not in body or "fbx-core" in body:
            fails.append(f"the issue names exactly the red jobs: {body}")
        expect("a second red run comments on it", report(tmp, red, open_issue, "failure"), 0, [["issue", "comment", "5"]])
        expect("a green run closes it", report(tmp, green, open_issue), 0, [["issue", "close", "5"]])
        expect("a green run with no issue does nothing", report(tmp, green), 0, [])
        expect("a skipped job in a nightly run is red, for the nightly run skips none", report(tmp, [("deploy-play", "skipped")]), 0, [["issue", "create"]])
        expect("a run red with no red job is red", report(tmp, green, conclusion="cancelled"), 0, [["issue", "create"]])
        expect("an answer short of jobs fails", report(tmp, green, total=101), 1, [])
        expect("an API failure fails", report(tmp, None), 1, [])
        expect("a run id that is not a number fails", report(tmp, green, run_id="7/../8"), 1, [])
    text = WORKFLOW.read_text()
    for what, planted, want in (("the workflow", text, []), ("one that follows pull requests' runs too", text.replace("github.event.workflow_run.event == 'schedule' && ", ""), ["job"]),
                                ("one that writes contents", text.replace("contents: read", "contents: write"), ["job"]), ("one that follows every branch", text.replace("    branches: [main]\n", ""), ["on"]),
                                ("one that runs another command", text.replace("check/nightly_report.py", "check/other.py"), ["steps"])):
        if workflow_problems(planted) != want:
            fails.append(f"{what}: {workflow_problems(planted)}, want {want}")
    if fails:
        sys.exit("FAIL: " + "; ".join(fails))
    print("PASS: nightly_report.py opens one issue naming a red nightly run's red jobs, comments on it when red again, closes it when green, and fails when GitHub's answer is missing or short; its workflow alone holds issues: write, for main's nightly runs only")


if __name__ == "__main__":
    main()
