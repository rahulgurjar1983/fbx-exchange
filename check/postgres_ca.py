import os
import re
import secrets
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"


def fail(message):
    sys.exit(f"FAIL: {message}")


def main():
    if len(sys.argv) != 1:
        sys.exit("usage: check/postgres_ca.py")
    found = re.findall(r"(?m)^x-debian-snapshot: &debian-snapshot \"(\w+)\"$", (DEPLOY / "compose.yaml").read_text())
    if len(found) != 1:
        fail("deploy/compose.yaml does not name the Debian snapshot once")
    tag = f"fbx-postgres-ca-{os.getpid()}-{secrets.token_hex(8)}"
    try:
        build = subprocess.run(["docker", "build", "-q", "-t", tag, "--build-arg", f"DEBIAN_SNAPSHOT={found[0]}",
                                "--build-context", f"snapshot={DEPLOY / 'snapshot'}", "-f", str(DEPLOY / "postgres" / "Dockerfile"),
                                str(DEPLOY / "postgres")], capture_output=True, text=True, timeout=3600, check=False)
        if build.returncode != 0:
            fail(f"deploy/postgres/Dockerfile did not build: {(build.stdout + build.stderr)[-1500:]}")
        check = subprocess.run(["bash", str(ROOT / "check" / "postgres_ca.sh"), tag], capture_output=True, text=True,
                               timeout=300, check=False)
        if check.returncode != 0:
            fail(f"the built image cannot verify S3's certificate: {(check.stdout + check.stderr)[-800:]}")
        print("PASS: the built postgres image lets postgres verify an S3 test chain through its default trust path")
    finally:
        subprocess.run(["docker", "image", "rm", tag], capture_output=True, timeout=120, check=False)


if __name__ == "__main__":
    main()
