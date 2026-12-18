import json
import posixpath
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
DATA = HERE / "tasks.json"
PLAY = "deploy/aws/ansible"
SITE = "pilot-site.yml"
KINDS = ("repo", "never", "host")
READ_ONLY = ("assert", "set_fact", "stat", "slurp", "find", "service_facts", "meta")
REPO_VARS = {"aws": "deploy/aws", "deploy": "deploy"}
UNREAD_PLAY = ("roles", "pre_tasks", "post_tasks")
PLAY_KEYS = ("name", "hosts", "become", "force_handlers", "vars", "tasks", "handlers")
UNREAD_TASK = ("block", "rescue", "always", "include_tasks", "include_role", "import_role", "import_playbook", "roles")
EXCEPT = ("; if the host will not follow the diff here, name the task in the input's expected_task_exceptions with the reason, "
          "and U1 will not judge it")


class Refused(Exception):
    pass


def git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True, check=False)


def classes(path=DATA):
    try:
        data = json.loads(Path(path).read_text())
    except (OSError, ValueError) as e:
        raise Refused(f"{path} is unreadable: {e}")
    tasks = data.get("tasks") if isinstance(data, dict) else None
    if not isinstance(tasks, dict) or not tasks:
        raise Refused(f"{path} holds no tasks object")
    for name, entry in tasks.items():
        if not isinstance(entry, dict) or entry.get("class") not in KINDS or not isinstance(entry.get("why"), str) or not entry["why"].strip():
            raise Refused(f"{path} classes the task {name!r} as {entry!r}; each task takes a class of {', '.join(KINDS)} and a why")
    return tasks


def lead(line):
    return len(line) - len(line.lstrip(" "))


def unquote(value):
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
        return value[1:-1]
    return value


def entry(line, indent):
    return lead(line) == indent and (line[indent:].startswith("- ") or line[indent:].rstrip() == "-")


def entries(lines, indent, where):
    out = []
    for line in lines:
        if not line.strip():
            if out:
                out[-1].append("")
            continue
        if entry(line, indent):
            out.append([line])
        elif lead(line) > indent and out:
            out[-1].append(line)
        else:
            raise Refused(f"{where} has the line {line!r}, which is not inside a task at indent {indent}")
    return out


def keys(block, indent):
    found = []
    for i, line in enumerate(block):
        if i == 0:
            text = line[indent + 2:]
        elif line.strip() and lead(line) == indent + 2:
            text = line.strip()
        else:
            continue
        m = re.match(r"([A-Za-z_][\w.]*):(?:\s+(.*))?$", text)
        if m:
            found.append((i, m.group(1), m.group(2) or ""))
    return found


def mapping(block, start, indent):
    out = []
    for line in block[start + 1:]:
        if line.strip() and lead(line) <= indent:
            break
        out.append(line)
    return out


def section(lines, key, where):
    out, inside = [], False
    for line in lines:
        if line == f"  {key}:":
            inside = True
            continue
        if inside:
            if line.strip() and lead(line) <= 2:
                break
            out.append(line)
    if not inside:
        raise Refused(f"{where} has no {key} section")
    return out


class Task:
    def __init__(self, name, block, indent, module, args):
        self.name, self.block, self.indent, self.module, self.args = name, block, indent, module, args

    def text(self):
        return "\n".join(line.rstrip() for line in self.block).rstrip()


def tasks_of(blocks, indent, where, read, out):
    for block in blocks:
        found = keys(block, indent)
        names = [v for _, k, v in found if k == "name"]
        modules = [(i, k, v) for i, k, v in found if k.startswith("ansible.builtin.")]
        if len(names) != 1 or not unquote(names[0]):
            raise Refused(f"{where} has a task without one name: {block[0].strip()!r}")
        name = unquote(names[0])
        for _, key, _ in found:
            if key.removeprefix("ansible.builtin.") in UNREAD_TASK:
                raise Refused(f"{where} uses {key} in the task {name!r}, which tasks.py does not read, so the tasks under it could change unchecked")
        if len(modules) != 1:
            raise Refused(f"{where} has the task {name!r} without one ansible.builtin module")
        i, module, value = modules[0]
        module = module[len("ansible.builtin."):]
        if module == "import_tasks":
            imported = unquote(value)
            text = read(imported)
            tasks_of(entries(text.splitlines(), 0, imported), 0, imported, read, out)
            continue
        loop = [k for k in found if k[1] == "loop"]
        items = mapping(block, loop[0][0], indent + 2) if loop else []
        out.setdefault(name, []).append(Task(name, block, indent, module, {"value": value, "args": mapping(block, i, indent + 2), "loop": items}))


def play(root, rev):
    def read(name):
        shown = git(root, "show", f"{rev}:{PLAY}/{name}")
        if shown.returncode != 0:
            raise Refused(f"{PLAY}/{name} is not in {rev}: {shown.stderr.strip()}")
        return shown.stdout

    out = {}
    for line in read(SITE).splitlines():
        if not line.strip():
            continue
        m = re.fullmatch(r"- (?:ansible\.builtin\.)?import_playbook: (\S+)", line)
        if m is None:
            raise Refused(f"{PLAY}/{SITE} at {rev} has the line {line!r}, not an import_playbook")
        book = unquote(m.group(1))
        lines = read(book).splitlines()
        if len([ln for ln in lines if entry(ln, 0)]) != 1:
            raise Refused(f"{book} at {rev} holds a second play, which tasks.py does not read")
        for line in lines:
            if not line.strip() or lead(line) > 2 or entry(line, 0):
                continue
            m = re.fullmatch(r"  (\w+):.*", line)
            if m is None:
                raise Refused(f"{book} at {rev} has the line {line!r}, neither a play nor a play key, which tasks.py does not read")
            if m.group(1) in UNREAD_PLAY:
                raise Refused(f"{book} at {rev} uses {m.group(1)}, which tasks.py does not read, so its tasks could change unchecked")
            if m.group(1) not in PLAY_KEYS:
                raise Refused(f"{book} at {rev} uses the play key {m.group(1)}, which tasks.py does not know")
        for key in ("tasks", "handlers"):
            if key == "handlers" and f"  {key}:" not in lines:
                continue
            tasks_of(entries(section(lines, key, f"{book} at {rev}"), 4, f"{book} at {rev}"), 4, f"{book} at {rev}", read, out)
    return out


def arg(lines, indent, key):
    for line in lines:
        if lead(line) == indent + 4 and line.strip().startswith(f"{key}:"):
            return unquote(line.strip()[len(key) + 1:])
    return None


def loop_items(lines, indent):
    items = []
    for line in lines:
        if lead(line) == indent + 4 and line.strip().startswith("- "):
            value = line.strip()[2:].strip()
            if value.startswith("{") and value.endswith("}"):
                items.append({k: unquote(v) for k, v in re.findall(r"(\w+):\s*(\"[^\"]*\"|'[^']*'|[^,}]+)", value[1:-1])})
            else:
                items.append(unquote(value))
        elif line.strip():
            raise Refused(f"cannot read the loop line {line!r}")
    return items


def sources(root, rev, task):
    if task.module not in ("copy", "template"):
        raise Refused(f"the task {task.name!r} is classed repo, but it is a {task.module} task, not a copy or template")
    args = task.args["args"]
    src = arg(args, task.indent, "src")
    if src is None:
        if arg(args, task.indent, "content") is None:
            raise Refused(f"the task {task.name!r} is classed repo, but it has neither a src nor a content")
        if "{{" in "\n".join(args) or "{%" in "\n".join(args):
            raise Refused(f"the task {task.name!r} is classed repo, but its content is made from variables the play is given")
        return []
    items = loop_items(task.args["loop"], task.indent) if task.args["loop"] else [None]
    out = []
    for item in items:
        def value(m):
            var = m.group(1)
            if var in REPO_VARS:
                return REPO_VARS[var]
            if var == "item" and isinstance(item, str):
                return item
            if var.startswith("item.") and isinstance(item, dict) and var[5:] in item:
                return item[var[5:]]
            raise Refused(f"the task {task.name!r} is classed repo, but its source {src} names {var}, which is not a path in this repository")
        path = re.sub(r"\{\{\s*([\w.]+)\s*\}\}", value, re.sub(r"\{\{\s*(item(?:\.\w+)?)\s*\}\}", value, src))
        path = posixpath.normpath(path)
        if path.startswith("..") or "{" in path:
            raise Refused(f"the task {task.name!r} is classed repo, but its source {src} is {path}, not a path in this repository")
        if git(root, "cat-file", "-e", f"{rev}:{path}").returncode != 0:
            raise Refused(f"the task {task.name!r} copies {path}, which is not in {rev}")
        out.append(path)
    return sorted(set(out))


def known(root, rev):
    if git(root, "cat-file", "-e", f"{rev}^{{commit}}").returncode != 0:
        raise Refused(f"the commit {rev} is not in this checkout, so the play's changes cannot be derived from git; fetch it")


def derive(root, frm, commit, table=None):
    table = classes() if table is None else table
    known(root, frm)
    known(root, commit)
    after, before = play(root, commit), play(root, frm)
    must, cannot, problems = {}, {}, []
    for name in sorted(after):
        entry = table.get(name)
        if entry is None:
            problems.append(f"the play at {commit} has the task {name!r}, which {DATA.relative_to(ROOT)} does not class; class it {', '.join(KINDS)} with a why")
            continue
        if entry["class"] == "never":
            for task in after[name]:
                if task.module not in READ_ONLY and not any(lead(ln) == task.indent + 2 and ln.strip() == "changed_when: false" for ln in task.block):
                    raise Refused(f"the task {name!r} is classed never, but it is a {task.module} task without changed_when: false, so the play can report it changed")
            cannot[name] = "the play never reports it changed (" + entry["why"] + ")"
        elif entry["class"] == "repo":
            paths = sorted({p for task in after[name] for p in sources(root, commit, task)})
            changed = []
            if paths:
                diff = git(root, "diff", "--name-only", frm, commit, "--", *paths)
                if diff.returncode != 0:
                    raise Refused(f"git diff {frm} {commit} failed: {diff.stderr.strip()}")
                changed = sorted(diff.stdout.split())
            if changed:
                must[name] = f"its source {', '.join(changed)} changed from {frm} to {commit}"
            elif [t.text() for t in before.get(name, [])] == [t.text() for t in after[name]]:
                held = f"its sources {', '.join(paths)}" if paths else "its content in the play"
                cannot[name] = f"no changed source: neither {held} nor the task itself changed from {frm} to {commit}"
    return must, cannot, set(after), problems


def check(root, spec, commit, table=None):
    must, cannot, names, problems = derive(root, spec["from"], commit, table)
    listed = spec["expected_changed_tasks"]
    excepted = spec.get("expected_task_exceptions", {})
    for name in sorted(excepted):
        if name not in names:
            problems.append(f"the input's expected_task_exceptions names the task {name!r}, which the play at {commit} does not have")
    for name in listed:
        if name not in names:
            problems.append(f"the input lists the task {name!r}, which the play at {commit} does not have")
        elif name in cannot and name not in excepted:
            problems.append(f"the input lists the task {name!r}, which cannot change: {cannot[name]}{EXCEPT}")
    for name in sorted(set(must) - set(listed) - set(excepted)):
        problems.append(f"the input does not list the task {name!r}, which must change: {must[name]}{EXCEPT}")
    return problems


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: tasks.py <input file> <commit>")
    try:
        spec = json.loads(Path(sys.argv[1]).read_text())
        problems = check(ROOT, spec, sys.argv[2])
    except (OSError, ValueError, KeyError) as e:
        sys.exit(f"FAIL: the input file {sys.argv[1]} is unreadable: {e}")
    except Refused as e:
        sys.exit(f"FAIL: {e}")
    if problems:
        for problem in problems:
            print(f"FAIL: {problem}")
        sys.exit(1)
    print(f"ok: the input's expected_changed_tasks hold every task the diff from {spec['from']} to {sys.argv[2]} must change and none it cannot")
    for name, reason in sorted(spec.get("expected_task_exceptions", {}).items()):
        print(f"EXCEPTED {json.dumps({'task': name, 'reason': reason})}")


if __name__ == "__main__":
    main()
