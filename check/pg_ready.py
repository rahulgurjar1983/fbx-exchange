import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

ROOT = Path(__file__).resolve().parent.parent
TCP = ["pg_isready", "-U", "postgres", "-h", "127.0.0.1"]
PID = ["psql", "-U", "postgres", "-h", "127.0.0.1", "-tAc", "select split_part(pg_read_file('postmaster.pid'), E'\\n', 1)"]
READY = re.compile(r"\[(\d+)\] LOG:  database system is ready to accept connections")


def compose_probe():
    compose = yaml.safe_load((ROOT / "deploy" / "compose.yaml").read_text())
    service = compose["services"]["postgres"]
    return service["image"], service["healthcheck"]["test"]


def docker(*args, check=True):
    return subprocess.run(["docker", *args], capture_output=True, text=True, check=check, timeout=120)


def main():
    if shutil.which("docker") is None:
        sys.exit("FAIL: docker is required")
    image, test = compose_probe()
    if test != ["CMD", *TCP]:
        sys.exit(
            f"FAIL: deploy/compose.yaml's PostgreSQL health check is {test}; it must be {['CMD', *TCP]}, "
            "because the image's first-boot init runs a temporary server on the Unix socket alone"
        )
    print("PASS: the stack's PostgreSQL health check probes TCP on 127.0.0.1")
    name = f"fbx-pg-ready-{int(time.time() * 1000)}"
    docker("run", "-d", "--name", name, "--label", f"fbx.test-env.root={ROOT}", "-e", "POSTGRES_PASSWORD=fbxtest",
           "--tmpfs", "/var/lib/postgresql/data:rw,size=1g", image)
    try:
        answered = None
        deadline = time.monotonic() + 120
        while answered is None and time.monotonic() < deadline:
            r = docker("exec", "-e", "PGPASSWORD=fbxtest", name, *PID, check=False)
            if r.returncode == 0:
                answered = r.stdout.strip()
            time.sleep(0.05)
        if answered is None:
            sys.exit("FAIL: PostgreSQL never answered over TCP in 120 s")
        ready = []
        while len(ready) < 2 and time.monotonic() < deadline:
            logs = docker("logs", name)
            ready = READY.findall(logs.stdout + logs.stderr)
            time.sleep(0.2)
        if len(ready) < 2:
            sys.exit(f"FAIL: expected the init server's and the real server's ready lines, saw {ready}")
        if answered != ready[-1] or answered == ready[0]:
            sys.exit(f"FAIL: the first server to answer over TCP was PID {answered}; the init server was {ready[0]}, the real one {ready[-1]}")
        print(f"PASS: over TCP only the real server answers (PID {answered}), never the init server (PID {ready[0]})")
    finally:
        try:
            docker("rm", "-f", name, check=False)
        except subprocess.TimeoutExpired:
            print(f"{name} was not removed in 120 s; it is labelled fbx.test-env.root, so the runner's clean-up removes it", file=sys.stderr)


if __name__ == "__main__":
    main()
