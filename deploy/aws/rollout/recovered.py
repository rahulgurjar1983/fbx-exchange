import argparse
import json
import posixpath
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare

HANDLER = "Restart the stack"
BLOCK = re.compile(r"(?m)^(?=(?:TASK|RUNNING HANDLER) \[)")
PLAYBOOK = "deploy/aws/ansible/pilot.yml"
IMPORT = re.compile(r"^\s*ansible\.builtin\.import_tasks:\s*(\S+)\s*$")
TASK = re.compile(r"^(\s*)- name:\s*(.*?)\s*$")


def read(root, commit, path):
    try:
        result = subprocess.run(["git", "-C", root, "show", f"{commit}:{path}"], capture_output=True, text=True)
    except OSError as e:
        raise OSError(f"{path} at {commit} cannot be read: {e}") from e
    if result.returncode != 0:
        raise OSError(f"{path} at {commit} cannot be read: {result.stderr.strip() or f'git show exited {result.returncode}'}")
    return result.stdout.splitlines()


def play_section(lines):
    out, inside = [], False
    for line in lines:
        if line.rstrip() == "  tasks:":
            inside = True
            continue
        if inside and (line.startswith("  handlers:") or (line and not line[0].isspace())):
            break
        if inside:
            out.append(line)
    return out


def play_tasks(root, commit, path, top):
    lines = play_section(read(root, commit, path)) if top else read(root, commit, path)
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
        for target in imported:
            names += play_tasks(root, commit, posixpath.normpath(posixpath.join(posixpath.dirname(path), target)), False)
    return names


def task_names(root, commit):
    return play_tasks(root, commit, PLAYBOOK, True)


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


def skipped_after(parts, fail_i, tasks, commit):
    kind, name, _ = parts[fail_i]
    if kind == "RUNNING HANDLER":
        before = [n for k, n, _ in parts[:fail_i] if k == "TASK"]
        name = before[-1] if before else ""
    if name not in tasks:
        raise LookupError(f"the failed task {name!r} is not in the playbook at {commit}; the record cannot say what was skipped")
    return tasks[tasks.index(name) + 1:]


def problems(play, expected, tasks, commit):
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
    detail = {"failed_task": name, "handler": "", "skipped": skipped_after(parts, fail_i, tasks, commit)}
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
    parser = argparse.ArgumentParser()
    parser.add_argument("directory")
    parser.add_argument("input_file")
    parser.add_argument("mode", nargs="?", choices=("task", "handler", "skipped"))
    parser.add_argument("--root", required=True)
    parser.add_argument("--commit", required=True)
    args = parser.parse_args()
    try:
        tasks = task_names(args.root, args.commit)
    except (OSError, ValueError) as e:
        sys.exit(f"FAIL: the playbook at {args.commit} is unreadable: {e}")
    try:
        play = (Path(args.directory) / "w8.log").read_text()
    except OSError as e:
        sys.exit(f"FAIL: w8.log is unreadable: {e}")
    expected = json.loads(Path(args.input_file).read_text())["expected_changed_tasks"]
    try:
        found, said, detail = problems(play, expected, tasks, args.commit)
    except LookupError as e:
        sys.exit(f"FAIL: {e}")
    if found:
        sys.exit("FAIL: W8 is not a restart that failed, or a task that failed before or after it with the handler after it, with nothing else: " + "; ".join(found))
    if args.mode:
        if args.mode == "task":
            print(detail["failed_task"])
        elif args.mode == "handler":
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
