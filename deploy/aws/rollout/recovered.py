import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare

HANDLER = "Restart the stack"
BLOCK = re.compile(r"(?m)^(?=(?:TASK|RUNNING HANDLER) \[)")
PLAYBOOK = Path(__file__).resolve().parent.parent / "ansible" / "pilot.yml"
IMPORT = re.compile(r"^\s*ansible\.builtin\.import_tasks:\s*(\S+)\s*$")
TASK = re.compile(r"^(\s*)- name:\s*(.*?)\s*$")


def play_section(path):
    lines, inside = [], False
    for line in path.read_text().splitlines():
        if line.rstrip() == "  tasks:":
            inside = True
            continue
        if inside and (line.startswith("  handlers:") or (line and not line[0].isspace())):
            break
        if inside:
            lines.append(line)
    return lines


def play_tasks(path, top):
    lines = play_section(path) if top else path.read_text().splitlines()
    blocks, indent, current = [], None, None
    for line in lines:
        m = TASK.match(line)
        if m and (indent is None or len(m.group(1)) == indent):
            indent = len(m.group(1))
            current = [m.group(2), []]
            blocks.append(current)
        elif current is not None:
            current[1].append(line)
    names = []
    for name, body in blocks:
        imported = [m.group(1) for m in (IMPORT.match(line) for line in body) if m]
        if not imported:
            names.append(name)
            continue
        try:
            names += play_tasks(path.parent / imported[0], False)
        except OSError:
            continue
    return names


def task_names():
    try:
        return play_tasks(PLAYBOOK, True)
    except (OSError, ValueError):
        return []


TASKS = task_names()


def blocks(play):
    found = []
    for block in BLOCK.split(play):
        m = re.match(r"(TASK|RUNNING HANDLER) \[(.*)\]", block)
        if m:
            found.append((m.group(1), m.group(2), block))
    return found


def handler_state(parts, handler_i):
    block = parts[handler_i][2]
    if re.search(r"(?m)^fatal: ", block):
        return "failed"
    if re.search(r"(?m)^(?:changed|ok): ", block):
        return "ran"
    return "missing"


def skipped_after(parts, fail_i, tasks):
    kind, name, _ = parts[fail_i]
    if kind == "RUNNING HANDLER":
        before = [n for k, n, _ in parts[:fail_i] if k == "TASK"]
        name = before[-1] if before else ""
    if name not in tasks:
        return []
    return tasks[tasks.index(name) + 1:]


def problems(play, expected):
    found = []
    detail = {"failed_task": "", "handler": "", "skipped": []}
    recap = re.search(r"unreachable=(\d+)\s+failed=(\d+)", play)
    if recap is None or recap.groups() != ("0", "1"):
        found.append(f"the play recap is {recap.groups() if recap else 'missing'}, not unreachable=0 failed=1")
    parts = blocks(play)
    handler = [i for i, (kind, name, _) in enumerate(parts) if kind == "RUNNING HANDLER" and name == HANDLER]
    if not handler:
        found.append(f"the play did not run {HANDLER}, so it never reached the stack's restart")
        return found, "", detail
    handler_i = handler[0]
    failed = [i for i, (_, _, block) in enumerate(parts) if re.search(r"(?m)^fatal: ", block)]
    if not failed:
        found.append("no task or handler failed in the play")
        return found, "", detail
    fail_i = failed[0]
    got = compare.changed_tasks(play)
    name = parts[fail_i][1]
    detail = {"failed_task": name, "handler": "", "skipped": skipped_after(parts, fail_i, TASKS)}
    if fail_i == handler_i:
        want = set(expected) - {HANDLER}
        if got != want:
            found.append(f"the play changed {sorted(got)}, not the input's tasks but the failed restart {sorted(want)}")
        detail["handler"] = "failed"
        return found, f"failed at {HANDLER}", detail
    extra = got - set(expected)
    if extra:
        found.append(f"the play changed {sorted(extra)}, which the input does not expect")
    if name in got:
        found.append(f"the play says it changed the task it failed at, {name}")
    state = handler_state(parts, handler_i)
    if state == "missing":
        found.append(f"the {HANDLER} block has no result, so the handler did not run and the play never showed the stack restarted")
    if fail_i < handler_i:
        if state == "failed":
            found.append(f"the {HANDLER} failed, so the play did not restart the stack before failing at {name}")
        detail["handler"] = "after" if state == "ran" else state
        said = f"failed at {name} and the forced {HANDLER} ran afterwards" if state == "ran" \
            else f"failed at {name} and the forced {HANDLER} failed afterwards"
        return found, said, detail
    detail["handler"] = "before" if state == "ran" else state
    return found, f"restarted the stack and failed after it at {name}", detail


def main():
    modes = ("task", "handler", "skipped")
    if len(sys.argv) not in (3, 4) or (len(sys.argv) == 4 and sys.argv[3] not in modes):
        sys.exit("usage: recovered.py <rollout directory> <input file> [" + "|".join(modes) + "]")
    try:
        play = (Path(sys.argv[1]) / "w8.log").read_text()
    except OSError as e:
        sys.exit(f"FAIL: w8.log is unreadable: {e}")
    found, said, detail = problems(play, json.loads(Path(sys.argv[2]).read_text())["expected_changed_tasks"])
    if found:
        sys.exit("FAIL: W8 is not a restart that failed, or a task that failed before or after it with the handler after it, with nothing else: " + "; ".join(found))
    if len(sys.argv) == 4:
        if sys.argv[3] == "task":
            print(detail["failed_task"])
        elif sys.argv[3] == "handler":
            print(detail["handler"])
        else:
            print(json.dumps(detail["skipped"]))
        return
    ran = {"after": "the forced restart handler ran after it", "before": "the forced restart handler ran before it",
           "failed": "the forced restart handler failed"}.get(detail["handler"], "")
    skipped = ", ".join(detail["skipped"]) if detail["skipped"] else "none"
    print(f"PASS: W8's play changed only the input's tasks and {said}; {ran}; skipped after the failure: {skipped}; "
          f"{detail['failed_task']} is outstanding")


if __name__ == "__main__":
    main()
