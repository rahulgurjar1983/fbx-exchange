import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAME = "postgres_ca_names_and_removes_only_its_own_image"
STAND_IN = """#!/usr/bin/env bash
printf '%s\\n' "$*" | head -n 1 >> "$FAKE_DOCKER_LOG"
if [ "$1" = image ] && [ -s "${FAKE_DOCKER_HOLD:-}" ] && kill -0 "$(cat "$FAKE_DOCKER_HOLD")" 2>/dev/null; then
  echo "build still running" >> "$FAKE_DOCKER_LOG"
fi
if [ "$1" = image ] && [ -n "${FAKE_DOCKER_SLOW_RM:-}" ]; then
  : > "$FAKE_DOCKER_SLOW_RM"
  sleep 2
  echo "rm finished" >> "$FAKE_DOCKER_LOG"
fi
[ "$1" = build ] || exit 0
if [ -n "${FAKE_DOCKER_HOLD:-}" ]; then
  printf '%s' "$$" > "$FAKE_DOCKER_HOLD.new"
  mv "$FAKE_DOCKER_HOLD.new" "$FAKE_DOCKER_HOLD"
  exec sleep 60
fi
: > "$FAKE_DOCKER_LOG.built"
for _ in $(seq 600); do
  [ -e "$FAKE_DOCKER_PEER.built" ] && exit 0
  sleep 0.1
done
echo "the other copy never built its image" >&2
exit 1
"""
SAME_PID = 4242
WRAP = (f"import os, runpy, sys; os.getpid = lambda: {SAME_PID}; sys.argv = [sys.argv[1]]; "
        "runpy.run_path(sys.argv[0], run_name='__main__')")
EARLY = """import os, runpy, signal, subprocess, sys, time
from pathlib import Path
class Early(subprocess.Popen):
    fired = False
    def __init__(self, args, *rest, **kwargs):
        super().__init__(args, *rest, **kwargs)
        if Early.fired or args[:2] != ["docker", "build"]:
            return
        Early.fired = True
        hold = Path(os.environ["FAKE_DOCKER_HOLD"])
        for _ in range(600):
            if hold.exists():
                break
            time.sleep(0.01)
        os.kill(os.getpid(), signal.SIGTERM)
        time.sleep(0.5)
subprocess.Popen = Early
sys.argv = [sys.argv[1]]
runpy.run_path(sys.argv[0], run_name="__main__")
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
        for label, peer in (("a", "b"), ("b", "a")):
            log = tmp / f"{label}.log"
            env = {**os.environ, "PATH": f"{tmp / 'bin'}:{os.environ['PATH']}", "FAKE_DOCKER_LOG": str(log),
                   "FAKE_DOCKER_PEER": str(tmp / f"{peer}.log")}
            proc = subprocess.Popen([sys.executable, "-I", "-c", WRAP, str(ROOT / "check" / "postgres_ca.py")], env=env,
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
            if str(SAME_PID) not in tag:
                fail(f"copy {label} (pid {SAME_PID}) built the tag {tag}, which does not carry its process id")
            if not ran or any(f" {tag} " not in f"{line} " for line in ran):
                fail(f"copy {label} ran the S3 chain check on another image than its own {tag}: {ran}")
            if removed != [tag]:
                fail(f"copy {label} removed {removed}, not only its own {tag}")
            tags.append(tag)
        if tags[0] == tags[1]:
            fail(f"two copies run at once with one process id, as in two containers, both built and removed {tags[0]}")
        cases = (("SIGINT", [signal.SIGINT], False, False), ("SIGTERM", [signal.SIGTERM], False, False),
                 ("SIGTERM before its build is registered", [], True, False),
                 ("SIGTERM, then SIGINT during the clean-up", [signal.SIGTERM, signal.SIGINT], False, True))
        for index, (case, stops, early, slow) in enumerate(cases):
            log = tmp / f"held-{index}.log"
            hold = tmp / f"held-{index}.building"
            removing = tmp / f"held-{index}.removing"
            env = {**os.environ, "PATH": f"{tmp / 'bin'}:{os.environ['PATH']}", "FAKE_DOCKER_LOG": str(log),
                   "FAKE_DOCKER_HOLD": str(hold)}
            if slow:
                env["FAKE_DOCKER_SLOW_RM"] = str(removing)
            start = ["-c", EARLY] if early else []
            proc = subprocess.Popen([sys.executable, "-I", *start, str(ROOT / "check" / "postgres_ca.py")], env=env,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            for _ in range(600):
                if hold.exists() or proc.poll() is not None:
                    break
                time.sleep(0.1)
            if not hold.exists():
                proc.kill()
                fail(f"check/postgres_ca.py never started its build: {proc.communicate(timeout=60)[0][-800:]}")
            for number, stop in enumerate(stops):
                if number:
                    for _ in range(600):
                        if removing.exists() or proc.poll() is not None:
                            break
                        time.sleep(0.01)
                    if not removing.exists():
                        fail(f"{case}: check/postgres_ca.py never began removing its image")
                proc.send_signal(stop)
            out, _ = proc.communicate(timeout=60)
            if proc.returncode == 0:
                fail(f"check/postgres_ca.py exited 0 though {case} ended its build")
            lines = log.read_text().splitlines()
            built = [line.split()[line.split().index("-t") + 1] for line in lines if line.startswith("build ") and " -t " in line]
            removed = [line.split()[-1] for line in lines if line.startswith("image rm ")]
            if len(built) != 1 or removed != built:
                fail(f"a build ended by {case} left its tag {built} behind: it removed {removed}: {out[-800:]}")
            if "build still running" in lines:
                fail(f"after {case} check/postgres_ca.py removed {built[0]} while its build was still running")
            if slow and ("rm finished" not in lines or proc.returncode != 128 + signal.SIGTERM):
                fail(f"after {case} the removal finished: {'rm finished' in lines}, and it exited {proc.returncode}, "
                     f"not the first signal's {128 + signal.SIGTERM}: {out[-800:]}")
    print(f"PASS {NAME}: two copies of check/postgres_ca.py with one process id, as in two containers, each build, "
          f"check and remove their own image ({tags[0]}, {tags[1]}), and neither removes anything until both have built, "
          "so a CI job and a builder run on one Docker daemon never remove each other's image; a build ended by "
          "SIGINT or SIGTERM, also before it is registered, is stopped, then its tag removed, and a second signal "
          "during that clean-up neither stops it nor changes the exit status")


if __name__ == "__main__":
    main()
