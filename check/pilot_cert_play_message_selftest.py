import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_cert_play as play

APT_FAILURE = """PLAY [x] ***
TASK [Gathering Facts] ***
ok: [localhost]

TASK [Packages] ***
fatal: [localhost]: FAILED! => {"changed": false, "msg": "Failed to fetch https://snapshot.ubuntu.com/ubuntu/20261101T000000Z/pool/universe/a/age/age_1.1.1_amd64.deb  503  Service Unavailable"}

PLAY RECAP ***
localhost : ok=1 changed=0 unreachable=0 failed=1
"""


def main():
    problems = []
    said = play.failure_summary(APT_FAILURE)
    if "TASK [Packages]" not in said or "503  Service Unavailable" not in said:
        problems.append(f"a play that failed in an apt task was summed up as {said!r}, without the task and its error")
    if play.failure_summary("TASK [x] ***\nok: [localhost]\n") != "":
        problems.append("a play with no failed task was summed up as a failure")
    if problems:
        print("FAIL M.1 a_failed_task_is_named: " + "; ".join(problems), file=sys.stderr)
        sys.exit(1)
    print("PASS M.1 a_failed_task_is_named: the summary of a play that failed before its disk task names the failed task and its error line")
    calls = []

    def record(*args, check=True, timeout=600, stdin=None):
        calls.append(list(args))
        return subprocess.CompletedProcess(["docker", *args], 0, "running\n", "")
    real = play.docker
    play.docker = record
    try:
        play.Host("fbx-test-label-selftest", "ubuntu:24.04")
    finally:
        play.docker = real
    want = ["--label", f"fbx.test-host.root={play.ROOT}"]
    runs = [c for c in calls if c[0] == "run"]
    if len(runs) != 1 or not any(runs[0][i:i + 2] == want for i in range(len(runs[0]))):
        print(f"FAIL M.2 the_test_host_carries_its_checkout_root: the test host was not started with {' '.join(want)}: {runs}", file=sys.stderr)
        sys.exit(1)
    print(f"PASS M.2 the_test_host_carries_its_checkout_root: the test host is started with --label fbx.test-host.root={play.ROOT}, the label check/ci_cleanup.sh removes for its own checkout")


if __name__ == "__main__":
    main()
