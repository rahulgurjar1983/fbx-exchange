import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
NAMES = ("exchange", "front", "minio", "chrony")


def loaded():
    said = os.environ.get("FBX_PREBUILT", "")
    if said not in ("", "loaded"):
        sys.exit(f"FAIL: FBX_PREBUILT is {said!r}, not loaded or unset")
    return said == "loaded"


def docker(*args):
    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=1200, check=False)
    if r.returncode != 0:
        sys.exit(f"FAIL: docker {' '.join(args)} exited {r.returncode}: {r.stderr.strip()[-1000:]}")


def tag(name, target, kind="ci-built"):
    docker("tag", f"fbx-{name}:{kind}", target)


def flags(project, page=False):
    if not loaded():
        return ["--build"]
    for name in NAMES:
        tag(name, f"fbx-{name}:{project}")
    if page:
        docker("build", "-q", "-t", f"fbx-page-test:{project}", str(HERE / "page_e2e"))
    return ["--no-build"]
