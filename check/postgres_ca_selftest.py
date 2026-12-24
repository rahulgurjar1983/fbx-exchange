import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAME = "postgres_ca_names_and_removes_only_its_own_image"
STAND_IN = """#!/usr/bin/env bash
printf '%s\\n' "$*" | head -n 1 >> "$FAKE_DOCKER_LOG"
exit 0
"""


def fail(message):
    sys.exit(f"FAIL {NAME}: {message}")


def main():
    if len(sys.argv) != 1:
        sys.exit("usage: check/postgres_ca_selftest.py")
    for tool in ("bash", "openssl"):
        if subprocess.run(["bash", "-c", f"command -v {tool}"], capture_output=True, check=False).returncode != 0:
            fail(f"{tool} is required")
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "bin").mkdir()
        docker = tmp / "bin" / "docker"
        docker.write_text(STAND_IN)
        docker.chmod(0o755)
        copies = []
        for label in ("a", "b"):
            log = tmp / f"{label}.log"
            env = {**os.environ, "PATH": f"{tmp / 'bin'}:{os.environ['PATH']}", "FAKE_DOCKER_LOG": str(log)}
            proc = subprocess.Popen([sys.executable, "-I", str(ROOT / "check" / "postgres_ca.py")], env=env,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            copies.append((label, log, proc))
        tags = []
        for label, log, proc in copies:
            out, _ = proc.communicate(timeout=300)
            if proc.returncode != 0:
                fail(f"copy {label} of check/postgres_ca.py exited {proc.returncode} on a stand-in docker: {out[-800:]}")
            lines = log.read_text().splitlines() if log.exists() else []
            built = [line.split()[line.split().index("-t") + 1] for line in lines if line.startswith("build ") and " -t " in line]
            removed = [line.split()[-1] for line in lines if line.startswith("image rm ")]
            ran = [line for line in lines if line.startswith("run ")]
            if len(built) != 1:
                fail(f"copy {label} built {len(built)} tagged images, not one: {lines}")
            tag = built[0]
            if str(proc.pid) not in tag:
                fail(f"copy {label} (pid {proc.pid}) built the tag {tag}, which does not carry its process id")
            if not ran or any(f" {tag} " not in f"{line} " for line in ran):
                fail(f"copy {label} ran the S3 chain check on another image than its own {tag}: {ran}")
            if removed != [tag]:
                fail(f"copy {label} removed {removed}, not only its own {tag}")
            tags.append(tag)
        if tags[0] == tags[1]:
            fail(f"two copies run at once both built and removed {tags[0]}")
    print(f"PASS {NAME}: two copies of check/postgres_ca.py run at once each build, check and remove an image tagged with "
          f"their own process id ({tags[0]}, {tags[1]}), so a CI job and a builder run on one Docker daemon never remove "
          "each other's image")


if __name__ == "__main__":
    main()
