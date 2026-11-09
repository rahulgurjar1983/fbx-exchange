import re
import sys
from pathlib import Path

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

ROOT = Path(__file__).resolve().parent.parent
FLEET = ["self-hosted", "fbx-heavy"]
NO_CACHE = ("actions/cache", "Swatinem/rust-cache")
SHA = re.compile(r"[0-9a-f]{40}")


def problems(workflow, name):
    found = []
    jobs = workflow.get("jobs") if isinstance(workflow, dict) else None
    if not isinstance(jobs, dict) or not jobs:
        return [f"{name}: no jobs"]
    for job_id, job in jobs.items():
        where = f"{name} job {job_id}"
        if job.get("runs-on") != FLEET:
            found.append(f"{where}: runs on {job.get('runs-on')!r}, not {FLEET!r}")
        for step in job.get("steps") or []:
            uses = step.get("uses")
            if uses is None:
                continue
            action, _, ref = str(uses).partition("@")
            if action.rsplit("/", 1)[-1].startswith("setup-"):
                found.append(f"{where}: {action} refuses a runner that is not a GitHub image")
            if action in NO_CACHE or action.startswith("actions/cache/"):
                found.append(f"{where}: {action} needs the hosted cache service")
            if not SHA.fullmatch(ref):
                found.append(f"{where}: {action} is pinned to {ref!r}, not a full commit SHA")
    return found


def main():
    paths = [Path(p) for p in sys.argv[1:]] or sorted((ROOT / ".github" / "workflows").glob("*.yml"))
    if not paths:
        sys.exit("FAIL: no workflow files")
    fails = []
    for path in paths:
        try:
            workflow = yaml.safe_load(path.read_text())
        except (OSError, yaml.YAMLError) as e:
            fails.append(f"{path.name}: unreadable: {e}")
            continue
        fails += problems(workflow, path.name)
    for f in fails:
        print(f"FAIL {f}")
    if fails:
        sys.exit(f"{len(fails)} failed")
    print(f"PASS: every job in {len(paths)} workflow file(s) runs on the fleet, uses no setup-* or cache action, and pins each action to a commit")


if __name__ == "__main__":
    main()
