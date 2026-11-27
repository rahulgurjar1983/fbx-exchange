import argparse
import re
import sys
from pathlib import Path

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

ROOT = Path(__file__).resolve().parent.parent
FLEET = ["self-hosted", "dl380"]
SCHEDULED_TRIGGERS = {"schedule", "workflow_dispatch"}
JOB_GRANTS = {("contents", "read"), ("issues", "write")}
FILING_RUNS = ("python3 -I check/daily_audit.py file", "python3 -I check/fuzz_journal.py file")
SHA = re.compile(r"[0-9a-f]{40}")
DIGEST = re.compile(r"@sha256:[0-9a-f]{64}")
STEP_SHELL = "bash --noprofile --norc check/ci_step_shell.sh {0}"


def step_problems(steps, where):
    found = []
    for step in steps or []:
        uses = step.get("uses") if isinstance(step, dict) else None
        if uses is None:
            continue
        uses = str(uses)
        if uses.startswith("./"):
            continue
        if uses.startswith("docker://"):
            if not DIGEST.search(uses):
                found.append(f"{where}: {uses} is not pinned to an image digest")
            continue
        action, _, ref = uses.partition("@")
        name = action.lower()
        if name.rsplit("/", 1)[-1].startswith("setup-"):
            found.append(f"{where}: {action} is a setup action, which may refuse a runner that is not a GitHub image")
        if "cache" in name:
            found.append(f"{where}: {action} keeps state in a cache this repo does not use")
        if not SHA.fullmatch(ref):
            found.append(f"{where}: {action} is pinned to {ref!r}, not a full commit SHA")
    return found


def image_problems(image, where):
    if not isinstance(image, str) or not DIGEST.search(image):
        return [f"{where}: image {image!r} is not pinned to a digest"]
    return []


def knob_problems(owner, where):
    env = owner.get("env") if isinstance(owner, dict) else None
    if not isinstance(env, dict):
        return []
    return [f"{where}: env sets {key}, a clean-up bound only ci_cleanup.sh may set" for key in env if str(key).startswith("FBX_CI_DOCKER_")]


def run_defaults(owner):
    defaults = owner.get("defaults") if isinstance(owner, dict) else None
    run = defaults.get("run") if isinstance(defaults, dict) else None
    return run if isinstance(run, dict) else {}


def shell_problems(job, steps, where):
    found = []
    job_run = run_defaults(job)
    if "shell" in job_run and job_run["shell"] != STEP_SHELL:
        found.append(f"{where}: its defaults.run.shell {job_run['shell']!r} is not {STEP_SHELL!r}")
    if "working-directory" in job_run:
        found.append(f"{where}: defaults.run.working-directory moves {STEP_SHELL!r} off the checkout")
    for step in steps or []:
        if not isinstance(step, dict):
            continue
        label = step.get("name") or step.get("run") or step.get("uses")
        if "shell" in step:
            found.append(f"{where} step {label!r}: sets its own shell {step['shell']!r}, so a cancel would leave its processes")
        if "working-directory" in step:
            found.append(f"{where} step {label!r}: its working-directory moves {STEP_SHELL!r} off the checkout")
        found += knob_problems(step, f"{where} step {label!r}")
    return found


def triggers(workflow):
    on = workflow.get("on", workflow.get(True)) if isinstance(workflow, dict) else None
    if isinstance(on, str):
        return {on: None}
    if isinstance(on, list):
        return {str(t): None for t in on}
    return on if isinstance(on, dict) else {}


def writer_problems(job, where):
    found = []
    for key in ("container", "services"):
        if key in job:
            found.append(f"{where}: the job that files issues has a {key}")
    for step in job.get("steps") or []:
        if not isinstance(step, dict):
            found.append(f"{where}: step {step!r} is not a mapping")
            continue
        uses = str(step.get("uses", ""))
        if "uses" in step and uses.partition("@")[0] != "actions/checkout":
            found.append(f"{where}: the job that files issues uses {uses}; only actions/checkout is allowed there")
        if "run" in step and str(step["run"]).strip() not in FILING_RUNS:
            found.append(f"{where}: the job that files issues runs {str(step['run']).strip()!r}; only one of {FILING_RUNS!r} is allowed there")
    return found


def scheduled_problems(workflow, on, name):
    found = []
    entries = on.get("schedule")
    if not isinstance(entries, list) or not entries:
        found.append(f"{name}: a scheduled workflow on {FLEET!r} needs a schedule")
    else:
        for entry in entries:
            if not isinstance(entry, dict) or set(entry) != {"cron"} or not isinstance(entry["cron"], str):
                found.append(f"{name}: schedule entry {entry!r} is not a cron line alone, which GitHub runs in UTC")
    if workflow.get("permissions") != {"contents": "read"}:
        found.append(f"{name}: top permissions are {workflow.get('permissions')!r}, not contents: read")
    concurrency = workflow.get("concurrency")
    group = concurrency.get("group") if isinstance(concurrency, dict) else concurrency
    if not isinstance(group, str) or not group:
        found.append(f"{name}: a scheduled workflow needs a concurrency group, so its runs queue")
    writers = []
    for job_id, job in (workflow.get("jobs") or {}).items():
        where = f"{name} job {job_id}"
        timeout = job.get("timeout-minutes") if isinstance(job, dict) else None
        if not isinstance(timeout, int) or isinstance(timeout, bool) or timeout <= 0:
            found.append(f"{where}: timeout-minutes is {timeout!r}, not a positive number")
        grants = job.get("permissions") if isinstance(job, dict) else None
        if grants is not None and (not isinstance(grants, dict) or not set(grants.items()) <= JOB_GRANTS):
            found.append(f"{where}: permissions {grants!r} ask for more than contents: read and issues: write")
        if isinstance(grants, dict) and grants.get("issues") == "write":
            writers.append(job_id)
            found += writer_problems(job, where)
    if len(writers) > 1:
        found.append(f"{name}: jobs {writers} all have issues: write; at most one job may file issues")
    return found


def workflow_problems(workflow, name):
    jobs = workflow.get("jobs") if isinstance(workflow, dict) else None
    if not isinstance(jobs, dict) or not jobs:
        return [f"{name}: no jobs"]
    found = []
    top = run_defaults(workflow)
    if top.get("shell") != STEP_SHELL:
        found.append(f"{name}: defaults.run.shell is {top.get('shell')!r}, not {STEP_SHELL!r}, so a cancelled step would leave its processes")
    if "working-directory" in top:
        found.append(f"{name}: defaults.run.working-directory moves {STEP_SHELL!r} off the checkout")
    found += knob_problems(workflow, name)
    on = triggers(workflow)
    scheduled = bool(on) and set(on) <= SCHEDULED_TRIGGERS
    if "schedule" in on and not scheduled:
        found.append(f"{name}: a scheduled workflow also runs on {sorted(set(on) - SCHEDULED_TRIGGERS)!r}; it may run only on {sorted(SCHEDULED_TRIGGERS)!r}")
    if scheduled:
        found += scheduled_problems(workflow, on, name)
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        if job.get("runs-on") != FLEET:
            found.append(f"{where}: runs on {job.get('runs-on')!r}, not {FLEET!r}")
        container = job.get("container")
        if container is not None:
            found += image_problems(container.get("image") if isinstance(container, dict) else container, f"{where} container")
        services = job.get("services") or {}
        for service, spec in (services.items() if isinstance(services, dict) else [("services", services)]):
            found += image_problems(spec.get("image") if isinstance(spec, dict) else None, f"{where} service {service}")
        found += step_problems(job.get("steps"), where)
        found += knob_problems(job, where)
        found += shell_problems(job, job.get("steps"), where)
    return found


def action_problems(action, name):
    runs = action.get("runs") if isinstance(action, dict) else None
    if not isinstance(runs, dict):
        return [f"{name}: no runs"]
    found = step_problems(runs.get("steps"), name)
    for step in runs.get("steps") or []:
        if isinstance(step, dict) and "run" in step:
            found.append(f"{name}: a run step in a local action, which defaults.run and {STEP_SHELL!r} do not reach")
    return found


def load(path):
    try:
        return yaml.safe_load(path.read_text()), None
    except (OSError, yaml.YAMLError) as e:
        return None, f"{path}: unreadable: {e}"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("files", nargs="*", type=Path)
    args = parser.parse_args()
    if args.files:
        workflows, actions = args.files, []
    else:
        github = args.root / ".github"
        workflows = sorted(p for p in (github / "workflows").glob("*") if p.suffix in (".yml", ".yaml"))
        actions = sorted(p for p in (github / "actions").rglob("action.*") if p.suffix in (".yml", ".yaml"))
    if not workflows:
        sys.exit("FAIL: no workflow files")
    fails = []
    for path in workflows:
        data, error = load(path)
        fails += [error] if error else workflow_problems(data, path.name)
    for path in actions:
        data, error = load(path)
        fails += [error] if error else action_problems(data, str(path.relative_to(args.root)))
    for f in fails:
        print(f"FAIL {f}")
    if fails:
        sys.exit(f"{len(fails)} failed")
    print(
        f"PASS: every job in {len(workflows)} workflow file(s) runs on {FLEET!r}, a scheduled one with a schedule, a queue, time limits and least permissions, and every workflow run step in {STEP_SHELL!r}, and no step there or in "
        f"{len(actions)} local action(s) uses a setup or cache action or an unpinned action, and every step, service and job image is pinned"
    )


if __name__ == "__main__":
    main()
