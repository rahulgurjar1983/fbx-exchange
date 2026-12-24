import os
import re
import secrets
import signal
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"


def fail(message):
    sys.exit(f"FAIL: {message}")


SIGNALS = {"defer": False, "first": None}


def stop(signum, _frame):
    if SIGNALS["first"] is None:
        SIGNALS["first"] = signum
    if not SIGNALS["defer"]:
        sys.exit(128 + signum)


def run(args, timeout, started):
    SIGNALS["defer"] = True
    try:
        proc = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        started.append(proc)
    finally:
        SIGNALS["defer"] = False
    if SIGNALS["first"] is not None:
        sys.exit(128 + SIGNALS["first"])
    out, _ = proc.communicate(timeout=timeout)
    return proc.returncode, out


def main():
    if len(sys.argv) != 1:
        sys.exit("usage: check/postgres_ca.py")
    found = re.findall(r"(?m)^x-debian-snapshot: &debian-snapshot \"(\w+)\"$", (DEPLOY / "compose.yaml").read_text())
    if len(found) != 1:
        fail("deploy/compose.yaml does not name the Debian snapshot once")
    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)
    tag = f"fbx-postgres-ca-{os.getpid()}-{secrets.token_hex(8)}"
    started = []
    try:
        code, out = run(["docker", "build", "-q", "-t", tag, "--build-arg", f"DEBIAN_SNAPSHOT={found[0]}",
                         "--build-context", f"snapshot={DEPLOY / 'snapshot'}", "-f", str(DEPLOY / "postgres" / "Dockerfile"),
                         str(DEPLOY / "postgres")], 3600, started)
        if code != 0:
            fail(f"deploy/postgres/Dockerfile did not build: {out[-1500:]}")
        code, out = run(["bash", str(ROOT / "check" / "postgres_ca.sh"), tag], 300, started)
        if code != 0:
            fail(f"the built image cannot verify S3's certificate: {out[-800:]}")
        print("PASS: the built postgres image lets postgres verify an S3 test chain through its default trust path")
    finally:
        SIGNALS["defer"] = True
        for proc in started:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
        subprocess.run(["docker", "image", "rm", tag], capture_output=True, timeout=120, check=False)
        if SIGNALS["first"] is not None:
            sys.exit(128 + SIGNALS["first"])

if __name__ == "__main__":
    main()
