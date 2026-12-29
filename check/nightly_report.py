import json
import os
import re
import subprocess
import sys

TITLE = "nightly CI is red on main"
REPO = "repos/{owner}/{repo}"


def gh(*args):
    r = subprocess.run(["gh", *args], capture_output=True, text=True, timeout=120, check=False)
    if r.returncode != 0:
        sys.exit(f"FAIL: gh {' '.join(args[:3])} exited {r.returncode}: {r.stderr.strip()[-500:]}")
    return r.stdout


def main():
    run_id = os.environ.get("FBX_NIGHTLY_RUN", "")
    if not re.fullmatch(r"[0-9]+", run_id):
        sys.exit(f"FAIL: FBX_NIGHTLY_RUN is {run_id!r}, not a run id")
    run = json.loads(gh("api", f"{REPO}/actions/runs/{run_id}"))
    answer = json.loads(gh("api", f"{REPO}/actions/runs/{run_id}/jobs?per_page=100"))
    if answer["total_count"] != len(answer["jobs"]):
        sys.exit(f"FAIL: GitHub gave {len(answer['jobs'])} of {answer['total_count']} jobs")
    red = [f"- {j['name']}: {j['conclusion']} ({j['html_url']})" for j in answer["jobs"] if j["conclusion"] != "success"]
    if run["conclusion"] != "success" and not red:
        red = [f"- the run ended {run['conclusion']}"]
    found = json.loads(gh("issue", "list", "--state", "open", "--limit", "1000", "--json", "number,title"))
    number = next((str(i["number"]) for i in found if i["title"] == TITLE), None)
    if not red:
        if number:
            gh("issue", "close", number, "--comment", f"Green again: {run['html_url']} on {run['head_sha']}.")
        print(f"PASS: nightly run {run_id} is green" + (f"; closed #{number}" if number else ""))
        return
    body = "\n".join([f"Run: {run['html_url']}", f"Commit: {run['head_sha']}", "", *red, "",
                      "These suites do not run before a release (check/ci_classes.toml, class deep). Fix the cause; the next green nightly run closes this issue."])
    if number:
        gh("issue", "comment", number, "--body", body)
    else:
        gh("issue", "create", "--title", TITLE, "--body", body)
    print(f"PASS: nightly run {run_id} is red in {len(red)} job(s); " + (f"commented on #{number}" if number else "opened one issue"))


if __name__ == "__main__":
    main()
