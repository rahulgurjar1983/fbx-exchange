import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHECK = HERE / "ci_jobs.py"
PIN = "fbc6f3992d24b796d5a048ff273f7fcc4a7b6c09"

GOOD = f"""
on: pull_request
jobs:
  check:
    runs-on: [self-hosted, fbx-heavy]
    steps:
      - uses: actions/checkout@{PIN}
      - run: true
"""

PLANTS = {
    "a hosted runner": GOOD.replace("[self-hosted, fbx-heavy]", "ubuntu-24.04"),
    "the fleet without its label": GOOD.replace("[self-hosted, fbx-heavy]", "[self-hosted]"),
    "no runs-on": GOOD.replace("    runs-on: [self-hosted, fbx-heavy]\n", ""),
    "setup-python": GOOD + f"      - uses: actions/setup-python@{PIN}\n",
    "setup-go": GOOD + f"      - uses: actions/setup-go@{PIN}\n",
    "actions/cache": GOOD + f"      - uses: actions/cache@{PIN}\n",
    "actions/cache/restore": GOOD + f"      - uses: actions/cache/restore@{PIN}\n",
    "Swatinem/rust-cache": GOOD + f"      - uses: Swatinem/rust-cache@{PIN}\n",
    "an action pinned to a tag": GOOD.replace(f"@{PIN}", "@v6"),
    "a second job on a hosted runner": GOOD + "  smoke:\n    runs-on: ubuntu-24.04\n    steps:\n      - run: true\n",
    "no jobs": "on: pull_request\n",
}


def run(text, tmp, name):
    path = Path(tmp) / f"{name}.yml"
    path.write_text(text)
    return subprocess.run([sys.executable, "-I", str(CHECK), str(path)], capture_output=True, text=True)


def main():
    fails = 0
    with tempfile.TemporaryDirectory() as tmp:
        good = run(GOOD, tmp, "good")
        if good.returncode != 0:
            fails += 1
            print(f"FAIL a fleet workflow is refused: {good.stdout}{good.stderr}")
        for i, (what, text) in enumerate(PLANTS.items()):
            r = run(text, tmp, f"plant{i}")
            if r.returncode == 0:
                fails += 1
                print(f"FAIL {what} is taken")
    if fails:
        sys.exit(f"{fails} failed")
    print(f"PASS: the CI job check refuses {len(PLANTS)} planted workflows and passes a fleet one")


if __name__ == "__main__":
    main()
