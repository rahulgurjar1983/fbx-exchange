import re
import sys
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import deploy_split as parts

ROOT = Path(__file__).resolve().parent.parent


def drop_cleanup(workflow):
    if "\n  deploy-host:" not in workflow:
        return workflow
    start = workflow.index("\n  deploy-host:")
    end = workflow.index("\n  deploy-node:")
    job = workflow[start:end]
    marker = "      - name: uv, Python, Node.js, Terraform, Ansible, shellcheck and MinIO, pinned and hash-checked (spec 1f)"
    if marker not in job:
        return workflow
    cut = job.index(marker)
    next_step = job.find("\n      - ", cut + len(marker))
    if next_step < 0:
        return workflow[:start] + job[:cut] + workflow[end:]
    return workflow[:start] + job[:cut] + job[next_step + 1:] + workflow[end:]


def other_time_limit(workflow):
    if "\n  deploy-host:" not in workflow:
        return workflow
    start = workflow.index("\n  deploy-host:")
    end = workflow.index("\n  deploy-node:")
    job = workflow[start:end]
    limit = re.search(r"\n    timeout-minutes: (\d+)\n", job)
    if limit is None:
        return workflow
    return workflow[:start] + job.replace(limit.group(0), f"\n    timeout-minutes: {int(limit.group(1)) + 1}\n", 1) + workflow[end:]


def plant(script, workflow, classes, name):
    return {
        "a check line left outside every part": (script.replace('\ncase "${1:-all}"', '\npython3 -I check/left_out.py\ncase "${1:-all}"', 1), workflow, classes),
        "a check line before the first part": (script.replace("set -euo pipefail\n", "set -euo pipefail\npython3 -I check/left_out.py\n", 1), workflow, classes),
        "all that skips a part": (script.replace("; part_host", "", 1), workflow, classes),
        "a part the case does not run": (script.replace("  host) part_host ;;\n", "", 1), workflow, classes),
        "an unknown part taken": (script.replace("; exit 2 ;;", "; exit 0 ;;", 1), workflow, classes),
        "a part with no job in the workflow": (script, workflow.replace("check/pilot_deploy.sh host", "true"), classes),
        "a job that runs the whole script": (script, workflow.replace("check/pilot_deploy.sh host", "check/pilot_deploy.sh"), classes),
        "a job that runs all": (script, workflow.replace("check/pilot_deploy.sh host", "check/pilot_deploy.sh all"), classes),
        "a part job ci-gate does not wait for": (script, workflow.replace("deploy-records, deploy-host,", "deploy-records,"), classes),
        "a part job decided by another name": (script, workflow.replace("'deploy-host') }}", "'deploy-records') }}"), classes),
        "a part job with another time limit": (script, other_time_limit(workflow), classes),
        "a part job without a shared setup step": (script, drop_cleanup(workflow), classes),
        "a part step that ends in || true": (script, workflow.replace("        run: check/pilot_deploy.sh host\n", "        run: check/pilot_deploy.sh host || true\n"), classes),
        "a part step that only echoes the command": (script, workflow.replace("        run: check/pilot_deploy.sh host\n", "        run: echo check/pilot_deploy.sh host\n"), classes),
        "a part step with an if": (script, workflow.replace("        run: check/pilot_deploy.sh host\n", "        run: check/pilot_deploy.sh host\n        if: false\n"), classes),
        "a part step that continues on error": (script, workflow.replace("        run: check/pilot_deploy.sh host\n", "        run: check/pilot_deploy.sh host\n        continue-on-error: true\n"), classes),
        "a header assignment that runs a command": (script.replace("set -euo pipefail\n", 'set -euo pipefail\nx="$(python3 -I check/left_out.py)"\n', 1), workflow, classes),
        "a header assignment that runs a backtick command": (script.replace("set -euo pipefail\n", "set -euo pipefail\nx=`python3 -I check/left_out.py`\n", 1), workflow, classes),
        "a third case branch": (script.replace('  *) echo "usage', '  x) python3 left.py ;;\n  *) echo "usage', 1), workflow, classes),
        "a class that runs one part's job only": (script, workflow, {**classes, "deploy-records": ["deploy-records"]}),
    }[name]


NAMES = [
    "a check line left outside every part",
    "a check line before the first part",
    "all that skips a part",
    "a part the case does not run",
    "an unknown part taken",
    "a part with no job in the workflow",
    "a job that runs the whole script",
    "a job that runs all",
    "a part job ci-gate does not wait for",
    "a part job decided by another name",
    "a part job with another time limit",
    "a part job without a shared setup step",
    "a part step that ends in || true",
    "a part step that only echoes the command",
    "a part step with an if",
    "a part step that continues on error",
    "a header assignment that runs a command",
    "a header assignment that runs a backtick command",
    "a third case branch",
    "a class that runs one part's job only",
]


def main():
    script, workflow, classes = parts.load_real(ROOT)
    fails = 0
    real = parts.problems(script, workflow, classes)
    if real:
        fails += 1
        print(f"FAIL the real script, workflow and class table are refused: {real}")
    ci = yaml.safe_load(workflow)
    jobs = ci.get("jobs", {})
    for job_id in ("deploy-records", "deploy-host"):
        job = jobs.get(job_id) or {}
        runs = [str(step.get("run", "")).strip() for step in job.get("steps", [])]
        fleet = [run for run in runs if "check/ci_slot.sh" in run or "check/ci_cleanup.sh" in run]
        if job.get("runs-on") != "ubuntu-24.04" or fleet:
            fails += 1
            print(f"FAIL the real {job_id} job still runs on the fleet: runs-on {job.get('runs-on')!r}, fleet steps {fleet}")
    for name in NAMES:
        got = parts.problems(*plant(script, workflow, classes, name))
        if not got:
            fails += 1
            print(f"FAIL {name} is taken")
    if fails:
        sys.exit(f"{fails} failed")
    print(f"PASS: the parts check takes the real script, workflow and class table and refuses {len(NAMES)} planted breaks: a check left outside every part, an `all` or case that skips a part, an unknown part taken, a part with no job, a job that runs the whole script, a job ci-gate does not wait for, another decision name or time limit, a class that runs one part's job only")


if __name__ == "__main__":
    main()
