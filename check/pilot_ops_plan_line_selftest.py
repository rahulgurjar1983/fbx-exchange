import os
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "deploy" / "aws" / "pilot-ops.sh"
HOST = "203.0.113.10"
SSH = """#!/bin/sh
cat > /dev/null
echo "writer         last record 0.4 s ago (more than 5 s is a stall)"
exit "${FAKE_SSH_RC:-0}"
"""
GH = """#!/bin/sh
[ "$*" = "issue list --repo rahulgurjar1983/fbx-exchange --label deploy-plan --state open --json number --limit 100" ] \\
  || { echo "gh: the stand-in does not know: $*" >&2; exit 2; }
[ -z "${FAKE_GH_FAIL:-}" ] || { echo "error connecting to api.github.com" >&2; exit 1; }
printf '%s\\n' "${FAKE_GH_OUT:-[]}"
"""


def fail(message):
    raise SystemExit(f"FAIL: {message}")


def run(tmp, gh_out=None, gh_fail=False, ssh_rc=0):
    bin_dir, config = tmp / "bin", tmp / "config"
    for directory in (bin_dir, config):
        directory.mkdir(exist_ok=True)
    for name, body in (("ssh", SSH), ("gh", GH)):
        (bin_dir / name).write_text(body)
        (bin_dir / name).chmod(0o755)
    (config / "pilot-exchange-known_hosts").write_text(f"{HOST} ssh-ed25519 AAAA\n")
    env = {**os.environ, "PATH": f"{bin_dir}:{os.environ['PATH']}", "FBX_PILOT_CONFIG": str(config), "FAKE_SSH_RC": str(ssh_rc)}
    if gh_out is not None:
        env["FAKE_GH_OUT"] = gh_out
    if gh_fail:
        env["FAKE_GH_FAIL"] = "1"
    return subprocess.run(["bash", str(SCRIPT), "health"], env=env, capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL)


def main():
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        r = run(tmp, gh_out='[{"number": 812}, {"number": 77}]')
        lines = r.stdout.splitlines()
        if r.returncode != 0 or lines[-1] != "deploy-plan    2 open: #77 #812" or not lines[0].startswith("writer "):
            fail(f"health should end with the open deploy-plan issues, sorted: {r.returncode} {lines} {r.stderr[-300:]}")
        r = run(tmp, gh_out="[]")
        if r.stdout.splitlines()[-1] != "deploy-plan    none open":
            fail(f"health should say no deploy-plan issue is open: {r.stdout}")
        r = run(tmp, gh_fail=True)
        if r.returncode != 0 or r.stdout.splitlines()[-1] != "deploy-plan    not read: gh could not list issues from here (skipped)":
            fail(f"health should skip the deploy-plan line and say so when gh cannot reach GitHub: {r.returncode} {r.stdout} {r.stderr[-300:]}")
        r = run(tmp, gh_out="not json")
        if not r.stdout.splitlines()[-1].startswith("deploy-plan    not read: "):
            fail(f"health should skip the deploy-plan line when gh answers garbage: {r.stdout}")
        r = run(tmp, gh_out="[]", ssh_rc=3)
        if r.returncode != 3:
            fail(f"health should keep the host's exit code: {r.returncode}")
    print("PASS: health lists the open deploy-plan issues, or says it could not read them, and keeps the host's exit code")


if __name__ == "__main__":
    if not all(__import__("shutil").which(tool) for tool in ("bash", "sh", "cat")):
        sys.exit("FAIL: bash, sh and cat are required")
    main()
