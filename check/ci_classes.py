import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
TABLE = HERE / "ci_classes.toml"
PRIVATE = "ci_classes.private.toml"
FULL = "full"
MAIN = "main"
SCHEDULED = "scheduled"
NOT_LITERAL = re.compile(r"[*?\[\]\\]")


class TableError(Exception):
    pass


def literal(entry):
    parts = entry.split("/")
    return bool(entry) and not NOT_LITERAL.search(entry) and not entry.startswith((":", "/")) and not entry.endswith("/") \
        and ".." not in parts and "" not in parts and entry == entry.strip()


def read(path):
    try:
        return tomllib.loads(Path(path).read_text())
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as e:
        raise TableError(f"{path}: unreadable: {e}") from e


def load(path=TABLE):
    data = read(path)
    extension = Path(path).with_name(PRIVATE)
    if extension.exists() and set(data) != {"classes", "paths"}:
        raise TableError(f"{path}: has tables {sorted(data)}, not only classes and paths")
    if extension.exists():
        more = read(extension)
        if more.get("extends") != Path(path).name or not isinstance(more.get("classes", {}), dict) or not isinstance(more.get("paths", {}), dict) \
                or set(more) - {"extends", "classes", "paths"}:
            raise TableError(f"{extension}: needs extends = \"{Path(path).name}\" and only [classes] and [paths] tables")
        if isinstance(data.get("classes"), dict) and isinstance(data.get("paths"), dict):
            data = {"classes": {**data["classes"], **more.get("classes", {})}, "paths": {**data["paths"], **more.get("paths", {})}}
        path = f"{path} extended by {extension.name}"
    found = structure_problems(data)
    if found:
        raise TableError(f"{path}: " + "; ".join(found))
    return data["classes"], data["paths"]


def structure_problems(data):
    classes = data.get("classes") if isinstance(data, dict) else None
    paths = data.get("paths") if isinstance(data, dict) else None
    if not isinstance(classes, dict) or not isinstance(paths, dict):
        return ["needs a [classes] table and a [paths] table"]
    found = []
    if set(data) != {"classes", "paths"}:
        found.append(f"has tables {sorted(data)}, not only classes and paths")
    for name, jobs in classes.items():
        if not isinstance(jobs, list) or not all(isinstance(j, str) and j for j in jobs) or len(set(jobs)) != len(jobs):
            found.append(f"class {name!r} is not a list of distinct job names")
    for need in (FULL, MAIN):
        if need not in classes:
            found.append(f"has no class {need!r}")
    if found:
        return found
    every = {j for jobs in classes.values() for j in jobs}
    if set(classes[FULL]) != every:
        found.append(f"class full runs {sorted(classes[FULL])}, not every job a class names {sorted(every)}")
    for name, jobs in classes.items():
        held = sorted(set(jobs) & set(classes.get(SCHEDULED, [])))
        if held and name not in (FULL, SCHEDULED):
            found.append(f"class {name!r} runs {held}, which only a scheduled or manual run may start: they are in class {SCHEDULED!r}")
    if not classes[MAIN]:
        found.append("class main runs no job, so a push to main would check nothing")
    for entry, name in paths.items():
        if not literal(entry):
            found.append(f"path {entry!r} is not a literal path inside the tree")
        if name not in classes:
            found.append(f"path {entry!r} names the class {name!r}, which is not in [classes]")
    return found


def classify(path, paths):
    best = None
    for entry in paths:
        if (path == entry or path.startswith(entry + "/")) and (best is None or len(entry) > len(best)):
            best = entry
    return (paths[best], best) if best is not None else (FULL, None)


def decide(event, files, classes, paths):
    if event == "pull_request":
        if not files:
            chosen, why = {FULL}, "the pull request changes no file"
        else:
            chosen = {classify(f, paths)[0] for f in files}
            why = f"{len(files)} changed file(s)"
    elif event == "push":
        chosen, why = {FULL}, "a push to main runs everything, so each merge carries the evidence its deploy needs"
    else:
        chosen, why = {FULL}, f"a {event or 'missing'} event runs everything"
    held_back = set(classes.get(SCHEDULED, [])) if event == "pull_request" else set()
    selected = {j for c in chosen for j in classes[c] if not (c == FULL and j in held_back)}
    skip = sorted(set(classes[FULL]) - selected)
    return sorted(chosen), sorted(selected), skip, why


def tracked(root):
    r = subprocess.run(["git", "-C", str(root), "ls-files", "-z"], capture_output=True, check=False)
    if r.returncode != 0:
        raise TableError(f"git ls-files in {root} exited {r.returncode}: {r.stderr.decode(errors='replace').strip()}")
    return [p for p in r.stdout.decode().split("\0") if p]


def tree_problems(paths, files):
    found = []
    for entry in paths:
        if not any(f == entry or f.startswith(entry + "/") for f in files):
            found.append(f"path {entry!r} matches no tracked file")
    return found


def main():
    args = sys.argv[1:]
    try:
        if len(args) == 2 and args[0] == "decide":
            classes, paths = load()
            files = [p for p in sys.stdin.buffer.read().decode().split("\0") if p]
            chosen, selected, skip, why = decide(args[1], files, classes, paths)
            print("skip=" + json.dumps(skip, separators=(",", ":")))
            print(f"ci_classes: classes {chosen}, jobs {selected}, skipped {skip}: {why}", file=sys.stderr)
            for f in files:
                cls, entry = classify(f, paths)
                print(f"ci_classes: {f} -> {cls} ({entry or 'no entry: unknown paths are full'})", file=sys.stderr)
            return
        if len(args) in (1, 2) and args[0] == "check":
            root = Path(args[1]) if len(args) == 2 else HERE.parent
            classes, paths = load(root / "check" / "ci_classes.toml")
            files = tracked(root)
            found = tree_problems(paths, files)
            if found:
                sys.exit("FAIL: check/ci_classes.toml: " + "; ".join(found))
            counts = {}
            for f in files:
                cls = classify(f, paths)[0]
                counts[cls] = counts.get(cls, 0) + 1
            print(f"PASS: each of {len(files)} tracked paths maps to exactly one class by its longest listed prefix, unknown paths to full: "
                  + ", ".join(f"{k} {v}" for k, v in sorted(counts.items())))
            return
    except TableError as e:
        sys.exit(f"FAIL: {e}")
    sys.exit("usage: ci_classes.py decide <event> < NUL-separated paths | ci_classes.py check [root]")


if __name__ == "__main__":
    main()
