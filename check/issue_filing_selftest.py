import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
WANT = {"daily-audit.yml": ("daily-audit", "daily-audit-file"), "fuzz-journal.yml": ("fuzz-journal", "fuzz-journal-file")}
fails = []
for name, (job, filer) in WANT.items():
    jobs = yaml.safe_load((ROOT / ".github" / "workflows" / name).read_text()).get("jobs", {})
    spec = jobs.get(filer) or {}
    if (spec.get("permissions") or {}).get("issues") != "write" or spec.get("needs") != job or "!cancelled()" not in str(spec.get("if")):
        fails.append(f"{name} has no {filer} job that needs {job}, runs unless cancelled and alone may write issues: {spec}")
for f in fails:
    print(f"FAIL {f}")
if fails:
    sys.exit(1)
print("PASS: the private daily audit and journal fuzz workflows each keep their issue-filing job after their run")
