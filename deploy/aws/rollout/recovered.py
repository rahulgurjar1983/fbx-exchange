import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare

HANDLER = "Restart the stack"


def problems(play, expected):
    found = []
    recap = re.search(r"unreachable=(\d+)\s+failed=(\d+)", play)
    if recap is None or recap.groups() != ("0", "1"):
        found.append(f"the play recap is {recap.groups() if recap else 'missing'}, not unreachable=0 failed=1")
    heading = f"RUNNING HANDLER [{HANDLER}]"
    after = play.split(heading, 1)[1] if heading in play else ""
    own = re.split(r"(?m)^(TASK|RUNNING HANDLER) \[", after, maxsplit=1)[0]
    if not re.search(r"(?m)^fatal: ", own):
        found.append(f"{HANDLER} did not fail in the play")
    got, want = compare.changed_tasks(play), set(expected) - {HANDLER}
    if got != want:
        found.append(f"the play changed {sorted(got)}, not the input's tasks but the failed restart {sorted(want)}")
    return found


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: recovered.py <rollout directory> <input file>")
    try:
        play = (Path(sys.argv[1]) / "w8.log").read_text()
    except OSError as e:
        sys.exit(f"FAIL: w8.log is unreadable: {e}")
    found = problems(play, json.loads(Path(sys.argv[2]).read_text())["expected_changed_tasks"])
    if found:
        sys.exit("FAIL: W8 is not a restart that failed and nothing else: " + "; ".join(found))
    print(f"PASS: W8's play changed the input's tasks and failed at {HANDLER} alone")


if __name__ == "__main__":
    main()
