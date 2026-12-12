import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare

HANDLER = "Restart the stack"
BLOCK = re.compile(r"(?m)^(?=(?:TASK|RUNNING HANDLER) \[)")


def blocks(play):
    found = []
    for block in BLOCK.split(play):
        m = re.match(r"(TASK|RUNNING HANDLER) \[(.*)\]", block)
        if m:
            found.append((m.group(1), m.group(2), block))
    return found


def problems(play, expected):
    found = []
    recap = re.search(r"unreachable=(\d+)\s+failed=(\d+)", play)
    if recap is None or recap.groups() != ("0", "1"):
        found.append(f"the play recap is {recap.groups() if recap else 'missing'}, not unreachable=0 failed=1")
    parts = blocks(play)
    handler = [i for i, (kind, name, _) in enumerate(parts) if kind == "RUNNING HANDLER" and name == HANDLER]
    if not handler:
        found.append(f"the play did not run {HANDLER}, so it never reached the stack's restart")
        return found, ""
    handler_i = handler[0]
    failed = [i for i, (_, _, block) in enumerate(parts) if re.search(r"(?m)^fatal: ", block)]
    if not failed:
        found.append("no task or handler failed in the play")
        return found, ""
    fail_i = failed[0]
    if fail_i < handler_i:
        found.append(f"the play failed at {parts[fail_i][1]}, before it reached {HANDLER}; W8R closes only a play that restarted, or failed after it")
        return found, ""
    got = compare.changed_tasks(play)
    if fail_i == handler_i:
        want = set(expected) - {HANDLER}
        if got != want:
            found.append(f"the play changed {sorted(got)}, not the input's tasks but the failed restart {sorted(want)}")
        return found, f"failed at {HANDLER}"
    name = parts[fail_i][1]
    extra = got - set(expected)
    if extra:
        found.append(f"the play changed {sorted(extra)}, which the input does not expect")
    if name in got:
        found.append(f"the play says it changed the task it failed at, {name}")
    return found, f"restarted the stack and failed after it at {name}"


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: recovered.py <rollout directory> <input file>")
    try:
        play = (Path(sys.argv[1]) / "w8.log").read_text()
    except OSError as e:
        sys.exit(f"FAIL: w8.log is unreadable: {e}")
    found, said = problems(play, json.loads(Path(sys.argv[2]).read_text())["expected_changed_tasks"])
    if found:
        sys.exit("FAIL: W8 is not a restart that failed, or a later task that failed after it, with nothing else: " + "; ".join(found))
    print(f"PASS: W8's play changed the input's tasks and {said}")


if __name__ == "__main__":
    main()
