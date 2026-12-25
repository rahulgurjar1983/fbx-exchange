import json
import os
import posixpath
import re
import subprocess
import sys
import tempfile
import textwrap
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(ROOT / "check"))
import compare
import migrations_additive
import tasks
from ci_release_evidence import page_only

USAGE = "usage: auto_input.py <from-commit> <to-commit> <out-file> [--accept <name>,<name>...]"
SETTINGS = "deploy/aws/pilot-settings.json"
STANDING = ("sign_up", "account_open_max", "compressed_snapshots")
SNAPSHOT_SETTINGS = ("compressed_snapshots", "pruned_snapshots")
ALWAYS = ("The stack's settings", "Restart the stack")
HOST_ENV_TASK = "The stack's settings"
UNIT = "/etc/systemd/system/fbx-pilot.service"
DEPLOYED = "/opt/fbx/deploy/"
HOST_FILES = {name: ("kratos/kratos.yml" if name == "kratos.yml" else name) for name in compare.FILES if name != "invites"}
TERMS_OVERLAY = "compose.pilot-terms.yaml"
TASK_STOPS = {
    "The stack's unit": "stack-unit",
    "sshd takes keys only and no root": "sshd",
    "The host's chrony takes the Amazon Time Sync endpoint alone": "chrony",
    "systemd-resolved answers no LLMNR or mDNS, so nothing listens on 5355 or 5353": "resolver",
}
BACKUP_TASK = "The backup and sealing units"
WIPE_SCRIPT = "pilot-wipe.sh"
RUNS = ("command", "shell", "script", "raw", "systemd_service")
TERMS_PATHS = ("deploy/aws/launch-terms.sh", "deploy/aws/compose.pilot-terms.yaml")
SMOKE_PATHS = ("deploy/aws/pilot-smoke-cleanup.sh", "deploy/aws/pilot-kratos-admin.sh", "check/pilot_rollout_smoke.py")
FORMAT_PATHS = ("crates/fbx-journal/src", "crates/fbx-io/src", "crates/fbx-server/src", "crates/fbx-budget/src/lib.rs")
FORMAT_LINE = r"^pub(\(crate\))? const \w*(FORMAT|RULE_VERSION)\w*\b"
MIGRATIONS = {"journal": "crates/fbx-io/migrations", "identity": "crates/fbx-api/migrations"}
NEVER = ("record-format", "launch-terms", "wipe", "sign-up")


class Unclassifiable(Exception):
    pass


class Tagged:
    def __init__(self, tag, value):
        self.tag, self.value = tag, value


class ComposeLoader(yaml.SafeLoader):
    pass


def tagged(loader, suffix, node):
    if isinstance(node, yaml.MappingNode):
        value = loader.construct_mapping(node, deep=True)
    elif isinstance(node, yaml.SequenceNode):
        value = loader.construct_sequence(node, deep=True)
    else:
        value = loader.construct_scalar(node)
    return Tagged(suffix, value)


ComposeLoader.add_multi_constructor("!", tagged)


def fail(message):
    print(f"FAIL: {message}", file=sys.stderr)
    sys.exit(2)


def git(*args):
    return tasks.git(ROOT, *args)


def show(rev, path):
    r = git("show", f"{rev}:{path}")
    return r.stdout if r.returncode == 0 else None


def resolve(rev):
    r = git("rev-parse", "--verify", "-q", f"{rev}^{{commit}}")
    if r.returncode != 0:
        fail(f"the commit {rev} is not in this checkout; fetch it")
    return r.stdout.strip()


def changed(frm, to, *paths):
    r = git("diff", "--name-only", "--no-renames", frm, to, "--", *paths)
    if r.returncode != 0:
        fail(f"git diff {frm} {to} failed: {r.stderr.strip()}")
    return r.stdout.split()


def slug(name):
    return re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")


def standing_at(rev):
    text = show(rev, SETTINGS)
    if text is None:
        return None
    try:
        found = json.loads(text)
    except ValueError as e:
        fail(f"{SETTINGS} at {rev} is not JSON: {e}")
    if not isinstance(found, dict) or set(found) != set(STANDING):
        fail(f"{SETTINGS} at {rev} holds {sorted(found) if isinstance(found, dict) else found!r}; it holds exactly {list(STANDING)}")
    if not isinstance(found["sign_up"], str) or type(found["account_open_max"]) is not int or type(found["compressed_snapshots"]) is not bool:
        fail(f"{SETTINGS} at {rev} has a value of the wrong type: {json.dumps(found)}")
    return found


def standing(frm, to, stops):
    after = standing_at(to)
    if after is None:
        try:
            after = json.loads((ROOT / SETTINGS).read_text())
        except (OSError, ValueError) as e:
            fail(f"{SETTINGS} is in neither {to} nor this checkout: {e}")
    before = standing_at(frm)
    if after["sign_up"] != "invited":
        stops.append(("sign-up", f"{SETTINGS} sets sign_up {after['sign_up']}; an automatic deploy never opens sign-up"))
    for key in STANDING:
        if key != "sign_up" and before is not None and before[key] != after[key]:
            name = f"record-format:{key}" if key in SNAPSHOT_SETTINGS else f"pilot-settings:{key}"
            stops.append((name, f"{SETTINGS} changes {key} from {json.dumps(before[key])} to {json.dumps(after[key])}"))
    return before or after, after


def table_at(to):
    text = show(to, str(tasks.DATA.relative_to(ROOT)))
    if text is None:
        return tasks.classes()
    with tempfile.NamedTemporaryFile("w", suffix=".json") as f:
        f.write(text)
        f.flush()
        return tasks.classes(f.name)


def notified(task):
    out, inside = [], False
    for line in task.block:
        if tasks.lead(line) == task.indent + 2 and line.strip().startswith("notify:"):
            value = line.strip()[len("notify:"):].strip()
            if value:
                return [tasks.unquote(value)]
            inside = True
        elif inside and tasks.lead(line) == task.indent + 4 and line.strip().startswith("- "):
            out.append(tasks.unquote(line.strip()[2:]))
        elif inside and line.strip():
            inside = False
    return out


def text_of(play, name):
    return [t.text() for t in play.get(name, [])]


def dests(rev, play):
    out = {}
    for name, found in play.items():
        for task in found:
            if task.module not in ("copy", "template"):
                continue
            dest = tasks.arg(task.args["args"], task.indent, "dest")
            if dest is None:
                continue
            lines = [ln for ln in task.args["loop"] if ln.strip()]
            items = tasks.loop_items(task.args["loop"], task.indent) if lines else [None]
            for i, item in enumerate(items):
                def value(m):
                    if m.group(1) is None and isinstance(item, str):
                        return item
                    if m.group(1) is not None and isinstance(item, dict) and m.group(1) in item:
                        return item[m.group(1)]
                    raise Unclassifiable(f"the task {name!r} at {rev} copies to {dest}, whose item this tool cannot read")
                where = re.sub(r"\{\{\s*item(?:\.(\w+))?\s*\}\}", value, dest)
                if where == UNIT:
                    rel = "fbx-pilot.service"
                elif where.startswith(DEPLOYED) and "{" not in where:
                    rel = where[len(DEPLOYED):]
                else:
                    continue
                one = tasks.Task(task.name, task.block, task.indent, task.module, {**task.args, "loop": [lines[i]] if lines else []})
                out[rel] = (name, one)
    return out


def source(rev, entry):
    found = tasks.sources(ROOT, rev, entry[1])
    if len(found) != 1:
        raise Unclassifiable(f"the task {entry[0]!r} at {rev} has {len(found)} sources for one file")
    return found[0]


def host_env_names(rev, play, settings):
    found = play.get(HOST_ENV_TASK, [])
    if len(found) != 1:
        raise Unclassifiable(f"the play at {rev} has {len(found)} tasks named {HOST_ENV_TASK!r}")
    try:
        content = yaml.safe_load(textwrap.dedent("\n".join(found[0].block)))[0]["ansible.builtin.copy"]["content"]
    except (yaml.YAMLError, LookupError, TypeError) as e:
        raise Unclassifiable(f"the task {HOST_ENV_TASK!r} at {rev} has no content this tool can read: {e}")
    names = set()
    for line in content.splitlines():
        s = line.strip()
        if not s or s == "{% endif %}":
            continue
        defined = re.fullmatch(r"\{% if (\w+) is defined %\}([A-Z][A-Z0-9_]*)=.*", s)
        true = re.fullmatch(r"\{% if \((\w+) \| default\(false\) \| string \| lower\) == 'true' %\}([A-Z][A-Z0-9_]*)=.*", s)
        plain = re.fullmatch(r"([A-Z][A-Z0-9_]*)=.*", s)
        if defined:
            names |= {defined.group(2)} if defined.group(1) in settings else set()
        elif true:
            names |= {true.group(2)} if settings.get(true.group(1)) is True else set()
        elif plain and "{%" not in s:
            names.add(plain.group(1))
        else:
            raise Unclassifiable(f"the task {HOST_ENV_TASK!r} at {rev} has the line {s!r}, which this tool cannot read")
    return names


def exchange_names(rev, deployed, host):
    unit = deployed.get("fbx-pilot.service")
    text = show(rev, source(rev, unit)) if unit else None
    starts = [ln for ln in (text or "").splitlines() if ln.startswith("ExecStart=")]
    if len(starts) != 1:
        raise Unclassifiable(f"the stack's unit at {rev} has {len(starts)} ExecStart lines")
    words = starts[0].split()
    files = [words[i + 1] for i, w in enumerate(words) if w == "-f" and i + 1 < len(words)] + [TERMS_OVERLAY]
    names = set()
    for rel in files:
        if rel not in deployed:
            continue
        try:
            model = yaml.load(show(rev, source(rev, deployed[rel])) or "", Loader=ComposeLoader) or {}
        except yaml.YAMLError as e:
            raise Unclassifiable(f"{rel} at {rev} is not YAML: {e}")
        services = model.get("services") or {}
        exchange = services.get("exchange") or {} if isinstance(services, dict) else None
        if not isinstance(exchange, dict):
            raise Unclassifiable(f"{rel} at {rev} gives the exchange service in a form this tool cannot read")
        env = exchange.get("environment") or {}
        tag = None
        if isinstance(env, Tagged):
            tag, env = env.tag, env.value or {}
            if tag not in ("reset", "override"):
                raise Unclassifiable(f"{rel} at {rev} tags the exchange's environment !{tag}, which this tool cannot read")
        pairs = env.items() if isinstance(env, dict) else [(str(v).split("=", 1)[0], str(v).split("=", 1)[1] if "=" in str(v) else None) for v in env]
        listed = {str(k) for k, v in pairs if v is not None or str(k) in host}
        names = listed if tag else names | listed
    lines = (show(rev, "Dockerfile") or "").splitlines()
    froms = [i for i, ln in enumerate(lines) if ln.startswith("FROM ")]
    for ln in lines[froms[-1] if froms else 0:]:
        if ln.startswith("ENV "):
            rest = ln[4:].strip()
            names |= set(re.findall(r"([A-Za-z_][A-Za-z0-9_]*)=", rest)) if "=" in rest else {rest.split()[0]}
    return names


def settings_change(frm, to, before, after, settings_before, settings_after, deployed_before, deployed_after, stops):
    try:
        old = {"host": host_env_names(frm, before, settings_before)}
        new = {"host": host_env_names(to, after, settings_after)}
        old["exch"] = exchange_names(frm, deployed_before, old["host"])
        new["exch"] = exchange_names(to, deployed_after, new["host"])
    except (Unclassifiable, tasks.Refused) as e:
        stops.append(("unclassifiable-settings", str(e)))
        return []
    added, gone = set(), set()
    for key in old:
        added |= new[key] - old[key]
        gone |= old[key] - new[key]
    for name in sorted(gone):
        stops.append((f"removed-setting:{name}", f"{name} leaves the stack's settings, which compare.py refuses"))
    for name in sorted(added):
        if name not in compare.PLACED and name not in compare.VALUE_PLACED:
            stops.append((f"unplaced-setting:{name}", f"{name} is new and compare.py has no placement rule for it"))
    return sorted(added)


def files_change(frm, to, deployed_before, deployed_after, stops):
    out = []
    try:
        for name, rel in HOST_FILES.items():
            if rel not in deployed_after:
                continue
            src = source(to, deployed_after[rel])
            was = source(frm, deployed_before[rel]) if rel in deployed_before else None
            if was != src or changed(frm, to, src):
                out.append(name)
    except (Unclassifiable, tasks.Refused) as e:
        stops.append(("unclassifiable-files", str(e)))
    return out


def migrations_change(frm, to, stops):
    out = {}
    for kind, d in MIGRATIONS.items():
        out[kind] = []
        r = git("diff", "--name-status", "--no-renames", frm, to, "--", d)
        if r.returncode != 0:
            fail(f"git diff {frm} {to} -- {d} failed: {r.stderr.strip()}")
        for line in r.stdout.splitlines():
            status, path = line.split("\t", 1)
            if status != "A":
                stops.append((f"edited-migration:{path}", f"{path} is {'deleted' if status == 'D' else 'edited'}; a released migration never changes"))
                continue
            if not re.fullmatch(r"V[0-9]+__.+\.sql", posixpath.basename(path)):
                stops.append((f"edited-migration:{path}", f"{path} is not a V<n>__<name>.sql migration"))
                continue
            v = migrations_additive.version(Path(path))
            out[kind].append(v)
            if exception(to, d, v, show(to, path) or ""):
                stops.append((f"non-additive-migration:{d}/V{v}", f"{path} is an exception to the additive rule (check/migrations_additive.py)"))
        out[kind].sort()
    return out


def exception(to, d, v, sql):
    if f"V{v}" in migrations_additive.REVIEWED.get(d, {}):
        return True
    earlier = {}
    listed = git("ls-tree", "--name-only", f"{to}:{d}").stdout.split()
    for name in sorted((n for n in listed if re.fullmatch(r"V[0-9]+__.+\.sql", n)), key=lambda n: migrations_additive.version(Path(n))):
        if migrations_additive.version(Path(name)) >= v:
            break
        for fn, sigs in migrations_additive.functions(show(to, f"{d}/{name}") or "").items():
            earlier.setdefault(fn, set()).update(sigs)
    created, new_functions = set(), set()
    for s, markers in migrations_additive.statements(sql):
        why = migrations_additive.judged(s, earlier, created, new_functions)
        kinds = {k for k, _ in markers}
        if "contract" in kinds or (why and kinds):
            return True
    return False


def format_lines(rev):
    r = git("grep", "-n", "-E", FORMAT_LINE, rev, "--", *FORMAT_PATHS)
    if r.returncode not in (0, 1):
        fail(f"git grep at {rev} failed: {r.stderr.strip()}")
    return sorted(re.sub(r":\d+:", ":", ln.split(":", 1)[1], count=1) for ln in r.stdout.splitlines())


def classify(frm, to):
    stops = []
    settings_before, settings_after = standing(frm, to, stops)
    old, new = format_lines(frm), format_lines(to)
    if old != new:
        moved = sorted(set(old) ^ set(new))
        stops.append(("record-format", f"a record format or rule version declaration changed: {', '.join(moved[:4])}"))
    if changed(frm, to, *TERMS_PATHS):
        stops.append(("launch-terms", f"{', '.join(changed(frm, to, *TERMS_PATHS))} changed"))
    if changed(frm, to, *SMOKE_PATHS):
        stops.append(("smoke-cleanup", f"{', '.join(changed(frm, to, *SMOKE_PATHS))} changed; the rollout's smoke runs the cleanup on the host"))
    migrations = migrations_change(frm, to, stops)
    try:
        table = table_at(to)
        before, after = tasks.play(ROOT, frm), tasks.play(ROOT, to)
        must, cannot, _, problems = tasks.derive(ROOT, frm, to, table)
    except tasks.Refused as e:
        stops.append(("unclassifiable-play", str(e)))
        return None, stops, False
    for problem in problems:
        name = re.search(r"has the task '(.*?)', which", problem)
        stops.append((f"unclassed-task:{slug(name.group(1)) if name else 'unknown'}", problem))
    roots = set(must) | set(ALWAYS)
    handlers = {h for n in roots for t in after.get(n, []) for h in notified(t)}
    expected = [n for n in after if n in roots or n in handlers]
    for name in after:
        moved = text_of(before, name) != text_of(after, name)
        if name in TASK_STOPS and (name in must or moved):
            stops.append((TASK_STOPS[name], f"the task {name!r} changes on the host"))
        elif moved and name in table and name not in must and name not in cannot and name not in ALWAYS and name not in handlers:
            stops.append((f"task-text:{slug(name)}", f"the task {name!r} changed and the diff cannot say whether the host will report it changed"))
        if "terms" in name.lower() and moved:
            stops.append(("launch-terms", f"the task {name!r} changed"))
        if any(WIPE_SCRIPT in ln for t in after[name] if t.module in RUNS for ln in t.block):
            stops.append(("wipe", f"the task {name!r} runs {WIPE_SCRIPT} on the host"))
    if BACKUP_TASK in after and BACKUP_TASK not in before:
        stops.append(("first-backup", f"the play at {frm} has no {BACKUP_TASK!r}, so the host holds no earlier backup and U3 needs first_backup"))
    try:
        deployed_before, deployed_after = dests(frm, before), dests(to, after)
    except Unclassifiable as e:
        stops.append(("unclassifiable-files", str(e)))
        return None, stops, False
    settings = settings_change(frm, to, before, after, settings_before, settings_after, deployed_before, deployed_after, stops)
    files = files_change(frm, to, deployed_before, deployed_after, stops)
    spec = {"from": frm, "expected_changed_tasks": expected, "expected_migrations": migrations, "expected_new_settings": settings,
            "expected_changed_files": files, **settings_after}
    paths = changed(frm, to)
    return (spec, table), stops, bool(paths) and all(page_only(p) for p in paths)


def unique(stops):
    seen, out = set(), []
    for name, detail in stops:
        if name not in seen:
            seen.add(name)
            out.append((name, detail))
    return out


def write(spec, table, to, out):
    problems = tasks.check(ROOT, spec, to, table)
    if problems:
        fail(f"tasks.py refuses the computed input: {'; '.join(problems)}")
    out = Path(out)
    fd, tmp = tempfile.mkstemp(dir=out.parent if str(out.parent) else ".", suffix=".json")
    with os.fdopen(fd, "w") as f:
        f.write(json.dumps(spec, indent=2) + "\n")
    r = subprocess.run([sys.executable, "-I", str(HERE / "input.py"), tmp], capture_output=True, text=True)
    if r.returncode != 0:
        os.unlink(tmp)
        fail(f"input.py refuses the computed input: {(r.stdout + r.stderr).strip()}")
    os.replace(tmp, out)


def main():
    args = sys.argv[1:]
    accept = None
    if len(args) == 5 and args[3] == "--accept":
        accept = args[4].split(",")
        if not all(n.strip() for n in accept):
            print(USAGE, file=sys.stderr)
            sys.exit(2)
        args = args[:3]
    if len(args) != 3:
        print(USAGE, file=sys.stderr)
        sys.exit(2)
    frm, to = resolve(args[0]), resolve(args[1])
    if frm == to:
        fail(f"from and to are the same commit {to}; there is nothing to roll out")
    computed, stops, page = classify(frm, to)
    stops = unique(stops)
    reasons = "; ".join(f"{name} ({detail.replace(';', ',')})" for name, detail in stops)
    found = {name for name, _ in stops}
    if accept is None:
        if stops:
            print(f"PLAN {reasons}")
            sys.exit(3)
    else:
        never = sorted(n for n in found if n.split(":")[0] in NEVER or n.startswith("unclassifiable"))
        if never:
            print(f"PLAN {', '.join(never)} can never be accepted (only a declared input with the owner's yes clears it); {reasons}")
            sys.exit(3)
        if set(accept) != found:
            print(f"PLAN the accepted names ({', '.join(sorted(set(accept)))}) are not exactly the stop set ({', '.join(sorted(found)) or 'none'})" + (f"; {reasons}" if reasons else ""))
            sys.exit(3)
    spec, table = computed
    write(spec, table, to, args[2])
    print(f"AUTO {'page' if page and not stops else 'stack'}")


if __name__ == "__main__":
    main()
