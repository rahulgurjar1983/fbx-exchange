import datetime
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
READY = "database system is ready to accept connections"


def compose_probe():
    compose = yaml.safe_load((ROOT / "deploy" / "compose.yaml").read_text())
    service = compose["services"]["postgres"]
    return service["image"], service["healthcheck"]["test"]


def docker(*args, check=True):
    return subprocess.run(["docker", *args], capture_output=True, text=True, check=check, timeout=120)


def stamp(text):
    return datetime.datetime.fromisoformat(text[:26].replace("Z", "") + "+00:00")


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
        first = None
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            if docker("exec", name, *TCP, check=False).returncode == 0:
                first = datetime.datetime.now(datetime.timezone.utc)
                break
            time.sleep(0.1)
        if first is None:
            sys.exit("FAIL: PostgreSQL never answered over TCP in 120 s")
        logs = docker("logs", "-t", name).stdout + docker("logs", "-t", name).stderr
        ready = [stamp(line) for line in logs.splitlines() if READY in line]
        if len(ready) < 2:
            sys.exit(f"FAIL: expected the init server's and the real server's ready lines, saw {len(ready)}")
        if first < ready[-1] - datetime.timedelta(milliseconds=500):
            sys.exit(f"FAIL: the TCP probe passed at {first}, before the real server was ready at {ready[-1]}")
        print(f"PASS: over TCP the image answers only once its real server is ready ({len(ready)} ready lines; the first is the init server's)")
    finally:
        try:
            docker("rm", "-f", name, check=False)
        except subprocess.TimeoutExpired:
            print(f"{name} was not removed in 120 s; it is labelled fbx.test-env.root, so check/ci_cleanup.sh removes it", file=sys.stderr)


if __name__ == "__main__":
    main()
