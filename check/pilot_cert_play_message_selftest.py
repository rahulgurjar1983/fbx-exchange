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


if __name__ == "__main__":
    main()
