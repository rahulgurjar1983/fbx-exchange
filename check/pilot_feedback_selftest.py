import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "deploy" / "aws" / "pilot-feedback.sh"
IDENTITY = "0e0db065-4e6d-4b0a-a26e-2d9d9eac20ca"
DOCKER = """#!/bin/sh
case "$1" in
  ps) echo abc123 ;;
  exec) cat "$FAKE_ROWS" ;;
  run) cat > /dev/null; printf 'HTTP/1.0 200 OK\\r\\n\\r\\n'; cat "$FAKE_IDENTITY" ;;
  *) echo "unexpected docker $*" >&2; exit 1 ;;
esac
"""


def fail(message):
    sys.exit(f"FAIL: {message}")


def run(rows, identity, *args):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "bin").mkdir()
        docker = tmp / "bin" / "docker"
        docker.write_text(DOCKER)
        docker.chmod(0o755)
        (tmp / "rows").write_text("".join(json.dumps(r) + "\n" for r in rows))
        (tmp / "identity").write_text(json.dumps(identity))
        env = {"PATH": f"{tmp / 'bin'}:{os.environ['PATH']}", "FAKE_ROWS": str(tmp / "rows"), "FAKE_IDENTITY": str(tmp / "identity")}
        return subprocess.run(["bash", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=120, check=False)


def main():
    row = {"id": 7, "received_at": "2026-12-07T01:02:03Z", "identity": IDENTITY, "account": "0" * 32, "view": "account",
           "agent": "Browser/1.0", "may_reply": True, "message": "first\nsecond"}
    evil = "tester\u001b]0;owned\u0007@example.test\r\u009b2J"
    r = run([row], {"traits": {"email": evil}})
    if r.returncode != 0:
        fail(f"pilot-feedback.sh exited {r.returncode}: {r.stderr[-300:]}")
    bad = sorted({hex(ord(c)) for c in r.stdout if (ord(c) < 32 and c != "\n") or 127 <= ord(c) < 160})
    if bad:
        fail(f"the operator's terminal would get control characters from the Kratos email: {bad}")
    if "tester" not in r.stdout or "@example.test" not in r.stdout or "  | second" not in r.stdout:
        fail(f"the feedback or the reply address is not printed: {r.stdout!r}")
    r = run([row], {}, "all", "extra")
    if r.returncode == 0 or "usage" not in r.stderr:
        fail("pilot-feedback.sh took two arguments")
    r = run([], {})
    if r.returncode != 0 or "no new feedback" not in r.stdout:
        fail(f"an empty read did not say so: {r.stdout!r} {r.stderr[-200:]}")
    print("PASS: pilot-feedback.sh prints no control character a Kratos email carries, prints the message and the reply address, refuses extra arguments and says when nothing is new")


main()
