import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
PLAYS = ("node.yml", "custody.yml")


def main():
    problems = []
    seen = 0
    for name in PLAYS:
        for play in yaml.safe_load((ROOT / "deploy" / "pilot-cert" / "ansible" / name).read_text()):
            for task in play.get("tasks", []):
                apt = task.get("ansible.builtin.apt")
                if apt is None or "deb" in apt:
                    continue
                seen += 1
                label = f"{name}: {task['name']!r}"
                if task.get("retries") != 5 or task.get("delay") != 10 or "until" not in task or "register" not in task:
                    problems.append(f"{label} does not retry 5 times, 10 s apart, until it succeeds")
                if apt.get("update_cache") and (apt.get("update_cache_retries") != 1 or "update_cache_retry_max_delay" in apt):
                    problems.append(f"{label} updates the package lists with the apt module's own retries ({apt.get('update_cache_retries', 'default 5')}) inside the task's retries, so a dead mirror is tried many times over")
    if seen != 3:
        problems.append(f"found {seen} apt tasks installing from a repository or updating, not 3")
    if problems:
        print("FAIL R.1 apt_tasks_retry_a_brief_outage_once_over: " + "; ".join(problems), file=sys.stderr)
        sys.exit(1)
    print(f"PASS R.1 apt_tasks_retry_a_brief_outage_once_over: all {seen} apt tasks of node.yml and custody.yml retry 5 times, 10 s apart, and a list update tries once per task attempt")


if __name__ == "__main__":
    main()
