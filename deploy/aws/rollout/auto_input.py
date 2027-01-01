import datetime
import fnmatch
import hashlib
import json
import os
import posixpath
import re
import subprocess
import sys
import tempfile
import textwrap
from collections import Counter
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(ROOT / "check"))
import compare
import migrations_additive
import tasks
from ci_release_evidence import EXCHANGE_INPUTS, inert, page_only
from release import net_image

USAGE = "usage: auto_input.py <from-commit> <to-commit> <out-file> [--page-live] [--registry]\n       auto_input.py --evidence <from-commit> <to-commit>"
SETTINGS = "deploy/aws/pilot-settings.json"
STANDING = ("sign_up", "account_open_max", "compressed_snapshots")
OPTIONAL = ("format3_switch",)
SNAPSHOT_SETTINGS = ("compressed_snapshots", "pruned_snapshots")
SERVICE_INPUTS = {
    "exchange": EXCHANGE_INPUTS,
    "minio": ("deploy/minio", "deploy/snapshot"),
    "chrony": ("deploy/chrony", "deploy/snapshot"),
    "front": ("deploy/front", "deploy/snapshot"),
    "postgres": ("deploy/postgres", "deploy/snapshot"),
}
PHASE_ENV_TASK = "The exchange's settings for this phase alone"
PAGE_TASK = "A rollout runs its own front image, so no page release outlives it"
HOST_ENV_TASK = "The stack's settings"
PACKAGES_TASK = "Packages"
FRONT_RESTART = "Restart the front"
COUNTER_SOURCES = ("The visitor counter script", "The visitor counter unit")
COUNTER_RUNS = "The visitor counter runs with the stack"
UNIT = "/etc/systemd/system/fbx-pilot.service"
DEPLOYED = "/opt/fbx/deploy/"
HOST_FILES = {name: UNIT if name == "fbx-pilot.service" else DEPLOYED + ("kratos/kratos.yml" if name == "kratos.yml" else name)
              for name in compare.FILES if name != "invites"}
KRATOS = DEPLOYED + "kratos/kratos.yml"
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
UNIT_DIRS = ("/etc/systemd/system/", "/etc/cron")
SCRIPT = re.compile(r"/opt/fbx/deploy/[A-Za-z0-9_./@-]*\.(?:sh|py)\b")
REPO_SCRIPT = re.compile(r"\{\{\s*(aws|deploy)\s*\}\}/([A-Za-z0-9_./@-]+)")
ROLLOUT = ("deploy/aws/pilot-rollout.sh", "deploy/aws/auto-deploy.sh", "check/pilot_rollout_smoke.py")
ROLLOUT_HOST = "deploy/aws/rollout/host"
PLAY_PATHS = ("deploy/aws/ansible", "deploy/aws/pilot-play.sh", "deploy/compose*.yaml", "deploy/aws/compose*.yaml", "deploy/aws/*.j2", "deploy/kratos")
RUNNER_PATHS = ("deploy/aws/pilot-rollout.sh", "deploy/aws/auto-deploy.sh")
PROTECTED = (
    ("sign-up", "invites_enforced|registration", PLAY_PATHS),
    ("sign-up", "invites_enforced", RUNNER_PATHS),
    *((key, key, PLAY_PATHS) for key in ("account_open_max", "book_open_max", "account_order_max", "order_window", *SNAPSHOT_SETTINGS)),
)
ITEM = re.compile(r"(?:\{\{.*?\}\}|\{%.*?%\}|[^\s|,])+")
OPENS = re.compile(r"^FBX_OPEN_REGISTRATION[=:] ?(.*)$")
INVITES_OFF = re.compile(r"invites_enforced\s*[:=]\s*['\"]?false\b|invites_enforced\s*\|\s*default\(\s*false\s*\)", re.I)
INVITE_SETTINGS = {"host": "FBX_INVITES_DIR", "exch": "FBX_REGISTRATION_INVITES"}
FORMAT_PATHS = ("crates/fbx-journal/src", "crates/fbx-io/src", "crates/fbx-server/src", "crates/fbx-budget/src/lib.rs")
FORMAT_LINE = r"^pub(\(crate\))? const \w*(FORMAT|RULE_VERSION)\w*\b"
WRITER_FILE = "crates/fbx-server/src/writer.rs"
FORMAT_TOKEN = r"\w*(FORMAT|RULE_VERSION)\w*"
CONST_NAME = re.compile(r"\bconst (\w+)")
MIGRATIONS = {"journal": "crates/fbx-io/migrations", "identity": "crates/fbx-api/migrations"}
REVIEWED = ("stack-unit", "sshd", "chrony", "resolver")
APPROVALS = "deploy/aws/rollout/approved-stops.json"
APPROVAL_DAYS = 14
APPROVAL_FIELDS = {"stop", "evidence_sha256", "date", "reason", "rehearsal"}
APPROVABLE = re.compile(r"format-switch|launch-terms|record-format(:\w+)?|pilot-settings:\w+|non-additive-migration:\S+|writer-path")
SWITCH_PATHS = ("deploy/aws/ansible", "deploy/aws/pilot-play.sh", "deploy/compose*.yaml", "deploy/aws/compose*.yaml", "deploy/aws/*.j2",
                "crates/fbx-api/src", "crates/fbx-server/src")
PLACES = (
    ("format-switch", r"format3_switch", SWITCH_PATHS),
    ("launch-terms", r"FBX_LAUNCH_TERMS", PLAY_PATHS),
)
READ_WINDOW = 6
NAMES_ONLY = re.compile(r"usage:|takes only")
WRITER_EFFECT = re.compile(r"schema_floor|\bGRANT\s+(?:ALL|EXECUTE|SELECT|INSERT|UPDATE|DELETE|USAGE|CREATE|CONNECT|TRIGGER|REFERENCES|TRUNCATE)\b"
                           r"|fbx_append|\b(?:INSERT\s+INTO|UPDATE|DELETE\s+FROM)\s+journal\b|format_upgrade", re.I)
CODEOWNERS_FILES = (".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS")
PR_ENV = "FBX_APPROVAL_PR"
WRITER_PATHS = ("deploy", ":(exclude)deploy/front", ":(exclude)deploy/staging", ":(exclude)deploy/aws/rollout/*.py")


class Unclassifiable(Exception):
    pass


class Stops(list):
    def __init__(self):
        super().__init__()
        self.evidence = {}

    def add(self, name, detail, part):
        self.append((name, detail))
        self.evidence.setdefault(name, {})[canon(part)] = part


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


def canon(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def digest(name, parts):
    return hashlib.sha256(canon({"stop": name, "evidence": sorted(parts, key=canon)}).encode()).hexdigest()


def file_part(rev, path):
    r = subprocess.run(["git", "-C", str(ROOT), "show", f"{rev}:{path}"], capture_output=True)
    return {"kind": "file", "path": path, "sha256": hashlib.sha256(r.stdout).hexdigest() if r.returncode == 0 else None}


def lines_part(old, new):
    return {"kind": "lines", "removed": sorted((Counter(old) - Counter(new)).elements()), "added": sorted((Counter(new) - Counter(old)).elements())}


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
    if not isinstance(found, dict) or not set(STANDING) <= set(found) <= set(STANDING) | set(OPTIONAL):
        fail(f"{SETTINGS} at {rev} holds {sorted(found) if isinstance(found, dict) else found!r}; it holds exactly {list(STANDING)} and may add {list(OPTIONAL)}")
    if not isinstance(found["sign_up"], str) or type(found["account_open_max"]) is not int or type(found["compressed_snapshots"]) is not bool:
        fail(f"{SETTINGS} at {rev} has a value of the wrong type: {json.dumps(found)}")
    if any(type(found[key]) is not bool for key in OPTIONAL if key in found):
        fail(f"{SETTINGS} at {rev} has a value of the wrong type: {json.dumps(found)}")
    return found


def standing(frm, to, stops):
    after = standing_at(to)
    if after is None:
        fail(f"{SETTINGS} is not in {to}; the pilot's standing settings come from the commit rolled out")
    before = standing_at(frm)
    if after["sign_up"] not in ("invited", "open"):
        stops.append(("sign-up", f"{SETTINGS} sets sign_up {after['sign_up']}; it is invited or open"))
    for key in STANDING + OPTIONAL:
        was, now = (before or {}).get(key, False if key in OPTIONAL else None), after.get(key, False if key in OPTIONAL else None)
        if key != "sign_up" and before is not None and was != now:
            name = "format-switch" if key == "format3_switch" else f"record-format:{key}" if key in SNAPSHOT_SETTINGS else f"pilot-settings:{key}"
            stops.add(name, f"{SETTINGS} changes {key} from {json.dumps(was)} to {json.dumps(now)}", {"kind": "setting", "key": key, "was": was, "now": now})
    return before or after, after


def table_at(to):
    text = show(to, str(tasks.DATA.relative_to(ROOT)))
    if text is None:
        fail(f"{tasks.DATA.relative_to(ROOT)} is not in {to}, so its play's tasks cannot be classed")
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
                if "{" in where or not where.startswith("/"):
                    continue
                one = tasks.Task(task.name, task.block, task.indent, task.module, {**task.args, "loop": [lines[i]] if lines else []})
                out[where] = (name, one)
    return out


def src_of(rev, entry):
    if entry is None or tasks.arg(entry[1].args["args"], entry[1].indent, "src") is None:
        return None
    return source(rev, entry)


def creates(task):
    return any(tasks.lead(ln) == task.indent + 4 and ln.strip().startswith("creates:") for ln in task.block)


def executed(rev, play, deployed):
    found, direct = set(), {}
    for where, entry in deployed.items():
        if where.startswith(UNIT_DIRS):
            found.add(where)
            src = src_of(rev, entry)
            found |= set(SCRIPT.findall(show(rev, src) or "" if src else entry[1].text()))
    for name, listed in play.items():
        for task in listed:
            if task.module in RUNS and not creates(task):
                found |= set(SCRIPT.findall(task.text()))
                for var, rest in REPO_SCRIPT.findall(task.text()):
                    direct[posixpath.normpath(f"{tasks.REPO_VARS[var]}/{rest}")] = name
    runners = list(ROLLOUT) + [f"{ROLLOUT_HOST}/{n}" for n in git("ls-tree", "--name-only", f"{rev}:{ROLLOUT_HOST}").stdout.split()]
    for path in runners:
        found |= set(SCRIPT.findall(show(rev, path) or ""))
    queue = [w for w in found if w.startswith(DEPLOYED)]
    while queue:
        src = src_of(rev, deployed.get(queue.pop()))
        text = show(rev, src) or "" if src else ""
        for where in deployed:
            if where.startswith(DEPLOYED) and where.endswith((".sh", ".py")) and where not in found and posixpath.basename(where) in text:
                found.add(where)
                queue.append(where)
    return found, direct


def host_commands(frm, to, before, after, deployed_before, deployed_after, stops):
    ran_before, direct_before = executed(frm, before, deployed_before)
    ran_after, direct_after = executed(to, after, deployed_after)
    for where in sorted(ran_before | ran_after):
        entry = deployed_after.get(where) or deployed_before.get(where)
        if entry is None:
            continue
        src, was = src_of(to, deployed_after.get(where)), src_of(frm, deployed_before.get(where))
        if src != was or (src and changed(frm, to, src)):
            name = entry[0]
            stops.append((TASK_STOPS.get(name, f"host-commands:{slug(name)}"), f"{where}, which the host runs, changes (the task {name!r})"))
    for path, name in sorted({**direct_before, **direct_after}.items()):
        if changed(frm, to, path):
            stops.append((TASK_STOPS.get(name, f"host-commands:{slug(name)}"), f"{path}, which the task {name!r} runs on the host, changed"))
    moved = changed(frm, to, ROLLOUT_HOST)
    if moved:
        stops.append(("host-commands:rollout-host-scripts", f"{', '.join(moved)}, which the rollout runs on the host as root, changed"))


def grep_lines(rev, pattern, paths):
    r = git("grep", "-n", "-i", "-E", pattern, rev, "--", *paths)
    if r.returncode not in (0, 1):
        fail(f"git grep at {rev} failed: {r.stderr.strip()}")
    return sorted(re.sub(r":\d+:", ":", ln.split(":", 1)[1], count=1) for ln in r.stdout.splitlines())


def registration(rev, deployed):
    src = src_of(rev, deployed.get(KRATOS))
    lines = (show(rev, src) or "").splitlines() if src else []
    heads = [i for i, ln in enumerate(lines) if ln.strip() == "registration:"]
    if len(heads) != 1:
        raise Unclassifiable(f"the Kratos configuration at {rev} has {len(heads)} registration blocks")
    block = [lines[heads[0]]]
    for ln in lines[heads[0] + 1:]:
        if ln.strip() and tasks.lead(ln) <= tasks.lead(lines[heads[0]]):
            break
        block.append(ln)
    return block


def items(line):
    found, out = ITEM.findall(line), []
    i = 0
    while i < len(found):
        item = found[i]
        while item.endswith((":", "=")) and i + 1 < len(found):
            i += 1
            item += " " + found[i]
        out.append(item)
        i += 1
    return out


def key_items(lines, pattern):
    out = []
    for line in lines:
        path, _, text = line.partition(":")
        out += [f"{path}:{item}" for item in items(text) if re.search(pattern, item, re.I)]
    return sorted(out)


def quoted(old, new):
    gone, came = list((Counter(old) - Counter(new)).elements()), list((Counter(new) - Counter(old)).elements())
    return f"was {' | '.join(ln[:200] for ln in gone[:2]) or 'nothing'}, now {' | '.join(ln[:200] for ln in came[:2]) or 'nothing'}"


def opening(item):
    value = item.split(":", 1)[1] if item.count(":") >= 1 else ""
    m = OPENS.match(value.strip())
    if not m:
        return False
    v = m.group(1).strip().strip("'\"")
    default = re.fullmatch(r"\$\{FBX_OPEN_REGISTRATION:-([^}]*)\}", v)
    if default:
        return default.group(1).strip().strip("'\"").lower() != "false"
    return "{{" not in v and "${" not in v and v.lower() not in ("", "false")


def protected(frm, to, deployed_before, deployed_after, stops):
    for name, pattern, paths in PROTECTED:
        old, new = grep_lines(frm, pattern, paths), grep_lines(to, pattern, paths)
        was, now = key_items(old, pattern), key_items(new, pattern)
        if was != now:
            stops.append((f"protected-line:{name}", f"a line that sets {name} changed and the two commits do not show its value is the same: {quoted(was, now)}"))
    sets = grep_lines(to, "FBX_OPEN_REGISTRATION", PLAY_PATHS)
    for item in key_items(sets, "FBX_OPEN_REGISTRATION"):
        if opening(item):
            stops.append(("sign-up", f"{item} opens sign-up at {to}"))
    off_before = {ln for ln in grep_lines(frm, "invites_enforced", PLAY_PATHS + RUNNER_PATHS) if INVITES_OFF.search(ln)}
    for line in grep_lines(to, "invites_enforced", PLAY_PATHS + RUNNER_PATHS):
        if INVITES_OFF.search(line) and line not in off_before:
            stops.append(("sign-up", f"{line[:200]} turns the invite list off at {to}"))
    try:
        old, new = registration(frm, deployed_before), registration(to, deployed_after)
        if old != new:
            stops.append(("protected-line:kratos-registration", f"the Kratos registration flow changed: {quoted([s.strip() for s in old], [s.strip() for s in new])}"))
    except (Unclassifiable, tasks.Refused) as e:
        stops.append(("unclassifiable-settings", str(e)))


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
    unit = deployed.get(UNIT)
    text = show(rev, source(rev, unit)) if unit else None
    starts = [ln for ln in (text or "").splitlines() if ln.startswith("ExecStart=")]
    if len(starts) != 1:
        raise Unclassifiable(f"the stack's unit at {rev} has {len(starts)} ExecStart lines")
    words = starts[0].split()
    files = [words[i + 1] for i, w in enumerate(words) if w == "-f" and i + 1 < len(words)] + [TERMS_OVERLAY]
    names = set()
    for rel in files:
        if DEPLOYED + rel not in deployed:
            continue
        try:
            model = yaml.load(show(rev, source(rev, deployed[DEPLOYED + rel])) or "", Loader=ComposeLoader) or {}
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
    for key, name in INVITE_SETTINGS.items():
        if name in old[key] and name not in new[key]:
            stops.append(("sign-up", f"{name} leaves the stack's settings, so the invite list is no longer enforced"))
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
                stops.add(f"non-additive-migration:{d}/V{v}", f"{path} is an exception to the additive rule (check/migrations_additive.py)", file_part(to, path))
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
        if why or "contract" in {k for k, _ in markers}:
            return True
    return False


def format_lines(rev):
    r = git("grep", "-n", "-E", FORMAT_LINE, rev, "--", *FORMAT_PATHS)
    if r.returncode not in (0, 1):
        fail(f"git grep at {rev} failed: {r.stderr.strip()}")
    return sorted(re.sub(r":\d+:", ":", ln.split(":", 1)[1], count=1) for ln in r.stdout.splitlines())


def writer_format_lines(rev):
    r = git("grep", "-n", "-E", FORMAT_TOKEN, rev, "--", WRITER_FILE)
    if r.returncode not in (0, 1):
        fail(f"git grep at {rev} failed: {r.stderr.strip()}")
    return sorted(re.sub(r":\d+:", ":", ln.split(":", 1)[1], count=1) for ln in r.stdout.splitlines())


def added_only(old, new, frm, to):
    if Counter(old) - Counter(new):
        return False
    added = list((Counter(new) - Counter(old)).elements())
    if not added or any(ln.startswith(f"{WRITER_FILE}:") for ln in added):
        return False
    known = {m.group(1) for ln in old for m in [CONST_NAME.search(ln)] if m}
    names = [m.group(1) if m else None for m in map(CONST_NAME.search, added)]
    if None in names or known & set(names) or len(set(names)) != len(names):
        return False
    return writer_format_lines(frm) == writer_format_lines(to)


def snapshot_value(rev, service):
    text = show(rev, "deploy/compose.backup.yaml" if service == "postgres" else "deploy/compose.yaml") or ""
    pattern = r"^ *DEBIAN_SNAPSHOT: *\"?([^\" ]*)\"?" if service == "postgres" else r"^x-debian-snapshot:.*\"([^\"]*)\""
    m = re.search(pattern, text, re.M)
    return m.group(1) if m else None


def image_inputs_changed(service, frm, to):
    return bool(changed(frm, to, *SERVICE_INPUTS[service])) or snapshot_value(frm, service) != snapshot_value(to, service)


def image_digest(service, rev):
    try:
        r = subprocess.run(["aws", "ecr", "describe-images", "--region", "us-east-1", "--repository-name", f"fbx-{service}",
                            "--image-ids", f"imageTag={rev}", "--query", "imageDetails[0].imageDigest", "--output", "text"],
                           capture_output=True, text=True)
    except OSError as e:
        fail(f"could not run aws ecr describe-images: {e.strerror}")
    if r.returncode:
        if "(ImageNotFoundException)" in r.stderr:
            return None
        fail(f"ECR did not answer for fbx-{service} at {rev} (exit {r.returncode}): {' '.join(r.stderr.split())[:300]}")
    digest = r.stdout.strip()
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest):
        fail(f"ECR did not give a digest for fbx-{service} at {rev}")
    return digest


def service_changed(service, frm, to, front):
    before = image_digest(service, frm)
    after = image_digest(service, to)
    if after is None:
        source = front if service == "front" else frm
        if image_inputs_changed(service, source, to):
            return True
        after = before if source == frm else image_digest(service, source)
    return after is None or after != before


def registry_images_changed(frm, to, front):
    return any(service_changed(service, frm, to, front) for service in SERVICE_INPUTS)


def place_lines(rev, pattern, paths):
    r = git("grep", "-l", "-i", "-E", pattern, rev, "--", *paths)
    if r.returncode not in (0, 1):
        fail(f"git grep at {rev} failed: {r.stderr.strip()}")
    out = []
    for found in sorted(r.stdout.split()):
        path = found.split(":", 1)[1]
        lines = (show(rev, path) or "").splitlines()
        keep = set()
        for i, line in enumerate(lines):
            if re.search(pattern, line, re.I):
                reads = path.endswith(".rs") and re.search(r'"FBX_\w+"', line)
                keep |= set(range(i, min(i + 1 + (READ_WINDOW if reads else 0), len(lines))))
        out += [f"{path}:{' '.join(lines[i].split())}" for i in sorted(keep) if lines[i].strip() and not lines[i].strip().startswith(("//", "#")) and not NAMES_ONLY.search(lines[i])]
    return out


def places(frm, to, stops):
    for name, pattern, paths in PLACES:
        old, new = place_lines(frm, pattern, paths), place_lines(to, pattern, paths)
        if Counter(old) != Counter(new):
            stops.add(name, f"a line that gives {pattern} its value or default changed: {quoted(old, new)}", lines_part(old, new))


def writer_path(frm, to, stops):
    r = git("diff", "-U0", "--no-renames", frm, to, "--", *WRITER_PATHS)
    if r.returncode != 0:
        fail(f"git diff {frm} {to} failed: {r.stderr.strip()}")
    path, added = None, []
    for line in r.stdout.splitlines():
        if line.startswith("+++ "):
            path = line[6:] if line.startswith("+++ b/") else None
        elif line.startswith("+") and path and WRITER_EFFECT.search(line):
            added.append(f"{path}:{' '.join(line[1:].split())}")
    if added:
        stops.add("writer-path", f"a host command or play task adds a line that can change what the live writer may write: {' | '.join(added[:2])}", lines_part([], added))


def approvals_at(rev):
    text = show(rev, APPROVALS)
    if text is None:
        return []
    try:
        found = json.loads(text)
    except ValueError as e:
        fail(f"{APPROVALS} at {rev} is not JSON: {e}")
    if not isinstance(found, list):
        fail(f"{APPROVALS} at {rev} is not a list")
    return found


def valid_entry(entry):
    if not isinstance(entry, dict) or set(entry) != APPROVAL_FIELDS or any(not isinstance(v, str) or not v.strip() for v in entry.values()):
        return None
    try:
        day = datetime.date.fromisoformat(entry["date"])
    except ValueError:
        return None
    if not APPROVABLE.fullmatch(entry["stop"]) or not re.fullmatch(r"[0-9a-f]{64}", entry["evidence_sha256"]) or "\n" in entry["reason"]:
        return None
    return day


class Unreviewed(Exception):
    pass


def gh_answer(path, paginate=False):
    command = ["gh", "api", path] + (["--paginate", "--jq", ".[] | tojson"] if paginate else [])
    try:
        r = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    except OSError as e:
        raise Unreviewed(f"could not run gh: {e.strerror}")
    if r.returncode != 0:
        raise Unreviewed(f"gh api {path} failed (exit {r.returncode}): {' '.join(r.stderr.split())[:200]}")
    try:
        return [json.loads(ln) for ln in r.stdout.splitlines() if ln.strip()] if paginate else json.loads(r.stdout)
    except ValueError:
        raise Unreviewed(f"the answer of gh api {path} is not JSON")


def code_owners(frm):
    for where in CODEOWNERS_FILES:
        text = show(frm, where)
        if text is None:
            continue
        owners = []
        for line in text.splitlines():
            words = line.split("#")[0].split()
            if len(words) > 1 and fnmatch.fnmatch(APPROVALS, words[0].lstrip("/").rstrip("/") + ("/*" if words[0].endswith("/") else "")):
                owners = [w[1:].lower() for w in words[1:] if w.startswith("@") and "/" not in w]
        return owners
    return []


def entry_commit(frm, to, entry):
    r = git("log", "--reverse", "--format=%H", f"{frm}..{to}", "--", APPROVALS)
    if r.returncode != 0:
        raise Unreviewed(f"git log {frm}..{to} failed: {r.stderr.strip()}")
    for sha in r.stdout.split():
        try:
            held = json.loads(show(sha, APPROVALS) or "[]")
        except ValueError:
            continue
        if canon(entry) in {canon(e) for e in held}:
            return sha
    raise Unreviewed(f"no commit in {frm}..{to} adds the approval")


def review_problem(frm, to, entry):
    try:
        owners = code_owners(frm)
        if not owners:
            raise Unreviewed(f"{frm} names no code owner for {APPROVALS}, so no review can approve it")
        number = os.environ.get(PR_ENV, "")
        if number:
            if not re.fullmatch(r"[0-9]+", number):
                raise Unreviewed(f"{PR_ENV} is not a pull request number")
        else:
            sha = entry_commit(frm, to, entry)
            found = [p for p in gh_answer(f"repos/{{owner}}/{{repo}}/commits/{sha}/pulls", True)
                     if isinstance(p, dict) and p.get("merged_at") and (p.get("base") or {}).get("ref") == "main"]
            if len(found) != 1:
                raise Unreviewed(f"no merged pull request into main (or more than one) holds the commit {sha[:12]} that adds the approval")
            number = str(found[0]["number"])
        pull = gh_answer(f"repos/{{owner}}/{{repo}}/pulls/{number}")
        author, head = pull["user"]["login"].lower(), pull["head"]["sha"]
        if os.environ.get(PR_ENV):
            if head != to:
                raise Unreviewed(f"the head {head[:12]} of pull request {number} is not the range head {to[:12]}")
        elif not pull.get("merged_at"):
            raise Unreviewed(f"pull request {number} is not merged")
        latest = {}
        for item in gh_answer(f"repos/{{owner}}/{{repo}}/pulls/{number}/reviews", True):
            if item["state"] in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"):
                latest[item["user"]["login"].lower()] = item
        reasons = []
        for login, item in sorted(latest.items()):
            if item["state"] != "APPROVED":
                reasons.append(f"the last review of {login} is {item['state']}")
            elif item["commit_id"] != head:
                reasons.append(f"{login} approved an older commit than the head commit {head[:12]}")
            elif login == author:
                reasons.append(f"{login} is the author of the pull request")
            elif login not in owners:
                reasons.append(f"{login} is not a code owner of {APPROVALS}")
            else:
                return None
        raise Unreviewed("no approving review counts: " + ("; ".join(reasons) or "no approving review"))
    except Unreviewed as e:
        return str(e)
    except (KeyError, TypeError, AttributeError):
        return "an answer of the GitHub API has an unexpected shape"


def annotate(stops, name, text):
    stops[:] = [(n, f"{d}; {text}" if n == name else d) for n, d in stops]


def settle(frm, to, stops):
    held, before = approvals_at(to), {canon(e) for e in approvals_at(frm)}
    r = git("show", "-s", "--format=%cs", to)
    if r.returncode != 0:
        fail(f"git show {to} failed: {r.stderr.strip()}")
    when = datetime.date.fromisoformat(r.stdout.strip())
    present = {name: digest(name, list(parts.values())) for name, parts in stops.evidence.items() if APPROVABLE.fullmatch(name) and any(n == name for n, _ in stops)}
    approved, notes = set(), []
    for entry in held:
        day = valid_entry(entry)
        new = canon(entry) not in before
        if day is None:
            if new:
                stops.append(("approval-invalid", f"an entry in {APPROVALS} is not one of {sorted(APPROVAL_FIELDS)} with an approvable stop name, a 64-hex hash and an ISO date: {canon(entry)[:200]}"))
            continue
        name, sha = entry["stop"], entry["evidence_sha256"]
        matched = present.get(name) == sha
        if matched and new:
            if -1 <= (when - day).days <= APPROVAL_DAYS:
                why = review_problem(frm, to, entry)
                if why:
                    stops.append(("approval-not-reviewed", f"the approval of {name} has no code owner's review: {why}"))
                    continue
                approved.add(name)
                notes.append((f"approved-stop {name}", f"{' '.join(entry['reason'].split())} (approved {entry['date']})"))
            else:
                annotate(stops, name, f"its approval dated {entry['date']} is outside the {APPROVAL_DAYS} days an approval lasts")
            continue
        if matched:
            annotate(stops, name, f"its approval dated {entry['date']} was already in the last release and approves nothing again")
        if new:
            stops.append(("approval-without-change", f"the approval of {name} ({sha[:12]}) is added but the range holds no stop {name} with that evidence hash"))
        else:
            notes.append(("unused approval", f"{name} {sha[:12]} dated {entry['date']} matches nothing new in this range; remove it"))
    stops[:] = [(n, d) for n, d in stops if n not in approved]
    return notes


def classify(frm, to, page_live=False, registry=False, front=None, approvals=True):
    stops = Stops()
    settings_before, settings_after = standing(frm, to, stops)
    old, new = format_lines(frm), format_lines(to)
    added_note = None
    if old != new:
        moved = sorted(set(old) ^ set(new))
        if added_only(old, new, frm, to):
            added_note = ("record-format-added", f"the code learns a format or rule version it does not yet use; added: {', '.join(moved[:4])}")
        else:
            stops.add("record-format", f"a record format or rule version declaration changed: {', '.join(moved[:4])}", lines_part(old, new))
    if changed(frm, to, *TERMS_PATHS):
        for path in changed(frm, to, *TERMS_PATHS):
            stops.add("launch-terms", f"{path} changed", file_part(to, path))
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
    for name in list(after) + [n for n in before if n not in after]:
        moved = text_of(before, name) != text_of(after, name)
        if name in TASK_STOPS and (name in must or moved):
            stops.append((TASK_STOPS[name], f"the task {name!r} changes on the host"))
        elif moved:
            stops.append((f"host-commands:{slug(name)}", f"the task {name!r} is {'new' if name not in before else 'gone' if name not in after else 'changed'} in the play, which runs as root on the host"))
        if "terms" in name.lower() and moved:
            stops.add("launch-terms", f"the task {name!r} changed", {"kind": "task", "name": name, "sha256": hashlib.sha256("\n".join(text_of(after, name)).encode()).hexdigest()})
        if any(WIPE_SCRIPT in ln for t in after.get(name, []) if t.module in RUNS for ln in t.block):
            stops.append(("wipe", f"the task {name!r} runs {WIPE_SCRIPT} on the host"))
    if BACKUP_TASK in after and BACKUP_TASK not in before:
        stops.append(("first-backup", f"the play at {frm} has no {BACKUP_TASK!r}, so the host holds no earlier backup and U3 needs first_backup"))
    try:
        deployed_before, deployed_after = dests(frm, before), dests(to, after)
    except Unclassifiable as e:
        stops.append(("unclassifiable-files", str(e)))
        return None, stops, False
    try:
        host_commands(frm, to, before, after, deployed_before, deployed_after, stops)
    except (Unclassifiable, tasks.Refused) as e:
        stops.append(("unclassifiable-host-commands", str(e)))
    protected(frm, to, deployed_before, deployed_after, stops)
    settings = settings_change(frm, to, before, after, settings_before, settings_after, deployed_before, deployed_after, stops)
    files = files_change(frm, to, deployed_before, deployed_after, stops)
    places(frm, to, stops)
    writer_path(frm, to, stops)
    approved_notes = settle(frm, to, stops) if approvals else []
    if any(not reviewed(name) for name, _ in stops):
        return None, stops, False
    images = (registry_images_changed(frm, to, front or frm) if registry else
              any(image_inputs_changed(service, frm, to) for service in SERVICE_INPUTS))
    host_settings_changed = images or settings_before.get("sign_up") != settings_after.get("sign_up") \
        or text_of(before, HOST_ENV_TASK) != text_of(after, HOST_ENV_TASK) or text_of(before, PHASE_ENV_TASK) != text_of(after, PHASE_ENV_TASK)
    front_new = service_changed("front", frm, to, front or frm) if registry else image_inputs_changed("front", frm, to)
    packages_moved = PACKAGES_TASK in after and text_of(before, PACKAGES_TASK) != text_of(after, PACKAGES_TASK)
    roots = set(must) | ({HOST_ENV_TASK} if host_settings_changed else set()) | ({PAGE_TASK} if page_live else set()) \
        | ({PACKAGES_TASK} if packages_moved else set())
    if any(name in must for name in COUNTER_SOURCES):
        roots.add(COUNTER_RUNS)
    exchange_new = service_changed("exchange", frm, to, frm) if registry else image_inputs_changed("exchange", frm, to)
    exchange_env = text_of(before, PHASE_ENV_TASK) != text_of(after, PHASE_ENV_TASK)
    handlers = {h for n in roots for t in after.get(n, []) for h in notified(t)}
    if host_settings_changed and (front_new or exchange_new or exchange_env):
        handlers.discard(FRONT_RESTART)
        roots.discard(FRONT_RESTART)
    expected = [n for n in after if n in roots or n in handlers]
    spec = {"from": frm, "expected_changed_tasks": expected, "expected_migrations": migrations, "expected_new_settings": settings,
            "expected_changed_files": files, **settings_after}
    notes = list(approved_notes)
    net = net_image(ROOT, to)
    if net and net != net_image(ROOT, frm):
        notes.append(("net-image", "the pinned net image changes; replacing net also restarts the exchange and front that share its network"))
    if added_note:
        notes.append(added_note)
    if settings_before["sign_up"] != settings_after["sign_up"]:
        notes.append(("sign-up", f"{SETTINGS} changes sign_up from {settings_before['sign_up']} to {settings_after['sign_up']}"))
    r = git("diff", "--name-status", "--no-renames", frm, to)
    if r.returncode != 0:
        fail(f"git diff {frm} {to} failed: {r.stderr.strip()}")
    rows = [line.split("\t", 1) for line in r.stdout.splitlines()]
    return (spec, table, notes), stops, bool(rows) and all(page_only(path) and (status in ("A", "M") or inert(path)) for status, path in rows)


def unique(stops):
    seen, out = set(), []
    for name, detail in stops:
        if name not in seen:
            seen.add(name)
            out.append((name, detail))
    return out


def reviewed(name):
    return name in REVIEWED or name.startswith("host-commands:")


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


def evidence(args):
    if len(args) != 2:
        print(USAGE, file=sys.stderr)
        sys.exit(2)
    frm, to = resolve(args[0]), resolve(args[1])
    _, stops, _ = classify(frm, to, approvals=False)
    for name, _ in unique(stops):
        if name in stops.evidence and APPROVABLE.fullmatch(name):
            parts = sorted(stops.evidence[name].values(), key=canon)
            print(f"EVIDENCE {name} {digest(name, parts)}")
            for part in parts:
                print(f"  {canon(part)}")


def options(rest):
    opts = set(rest)
    if len(opts) != len(rest) or opts - {"--page-live", "--registry"}:
        print(USAGE, file=sys.stderr)
        sys.exit(2)
    return opts


def plan(stops):
    print("PLAN " + ",".join(name for name, _ in stops))
    for name, detail in stops:
        print(f"{name}: {' '.join(detail.split())}")
    sys.exit(3)


def main():
    args = sys.argv[1:]
    if args[:1] == ["--evidence"]:
        evidence(args[1:])
        return
    if len(args) < 3:
        print(USAGE, file=sys.stderr)
        sys.exit(2)
    opts = options(args[3:])
    args = args[:3]
    frm, to = resolve(args[0]), resolve(args[1])
    if frm == to:
        fail(f"from and to are the same commit {to}; there is nothing to roll out")
    ancestry = git("merge-base", "--is-ancestor", frm, to)
    if ancestry.returncode == 1:
        fail(f"{frm} is not an ancestor of {to}; a rollout only moves the pilot forward along main")
    if ancestry.returncode != 0:
        fail(f"git merge-base --is-ancestor {frm} {to} failed: {ancestry.stderr.strip()}")
    front = os.environ.get("FBX_PILOT_FRONT_RELEASE") if "--registry" in opts else None
    if front:
        if not re.fullmatch(r"[0-9a-f]{40}", front):
            fail("FBX_PILOT_FRONT_RELEASE must name a full commit")
        front = resolve(front)
    computed, stops, page = classify(frm, to, "--page-live" in opts, "--registry" in opts, front)
    stops = unique(stops)
    blocking = [(name, detail) for name, detail in stops if not reviewed(name)]
    if blocking:
        plan(blocking)
    spec, table, notes = computed
    write(spec, table, to, args[2])
    print(f"AUTO {'page' if page and not (stops or notes) else 'stack'}")
    for name, detail in stops + notes:
        print(f"NOTE {name}: {' '.join(detail.split())}")


if __name__ == "__main__":
    main()
