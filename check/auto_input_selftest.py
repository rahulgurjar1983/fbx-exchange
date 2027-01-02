import datetime
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TREE = ["deploy", "Dockerfile", "check/fbx_request.py", "check/migrations_additive.py", "check/ci_release_evidence.py", "check/ci_classes.py",
        "check/ci_classes.toml", "check/pilot_rollout_smoke.py", "crates/fbx-io/migrations", "crates/fbx-api/migrations", "crates/fbx-journal/src",
        "crates/fbx-io/src", "crates/fbx-server/src", "crates/fbx-budget/src", "crates/fbx-api/src"]
GIT_IDENT = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid"}
ALWAYS = ["The stack's settings", "Restart the stack"]
APPROVAL_DAYS = 14
STANDING = {"sign_up": "open", "account_open_max": 20, "compressed_snapshots": True}
UNIT_TASK = "The stack's unit"
PAGE_TASK = "A rollout runs its own front image, so no page release outlives it"
SCRIPT_TASK = "The visitor counter script"
UNIT_COUNTER_TASK = "The visitor counter unit"
RUNS_TASK = "The visitor counter runs with the stack"
WIPE_TASK = "The script that wipes the host's state"
BACKUP_TASK = "The backup and sealing units"
HOST_ENV_ANCHOR = "      FBX_SECRETS=/opt/fbx/state/secrets\n"
def module_reviewed_problems(root):
    import importlib.util
    path = root / "deploy" / "aws" / "rollout" / "auto_input.py"
    spec = importlib.util.spec_from_file_location("auto_input_under_test", path)
    old = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
    except Exception as e:
        return [f"auto_input.py could not be loaded: {e!r}"]
    finally:
        sys.dont_write_bytecode = old
    reviewed = getattr(module, "reviewed", None)
    if not callable(reviewed):
        return ["auto_input.py has no reviewed(name) rule"]
    problems = []
    for name in ("stack-unit", "sshd", "chrony", "resolver", "host-commands:anything"):
        if not reviewed(name):
            problems.append(f"{name!r} should be reviewed")
    for name in ("format-switch", "record-format", "record-format:compressed_snapshots", "future-stop", "pilot-settings:account_open_max", "first-backup"):
        if reviewed(name):
            problems.append(f"{name!r} should block")
    return problems


results = []


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True, check=True, env={**os.environ, **GIT_IDENT}).stdout.strip()


def build(dest):
    listed = subprocess.run(["git", "-C", str(ROOT), "ls-files", "--cached", "--others", "--exclude-standard", "--", *TREE],
                            capture_output=True, text=True, check=True).stdout.split()
    for rel in listed:
        if (ROOT / rel).is_file():
            (dest / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / rel, dest / rel)
    settings(dest, sign_up=STANDING["sign_up"])
    (dest / "deploy" / "aws" / "rollout" / "approved-stops.json").write_text("[]\n")
    (dest / ".github").mkdir(exist_ok=True)
    (dest / ".github" / "CODEOWNERS").write_text("/deploy/aws/rollout/approved-stops.json @rahulgurjar1983\n/.github/CODEOWNERS @rahulgurjar1983\n")
    (dest / ".gitignore").write_text("__pycache__/\n")
    git(dest, "init", "-q", "-b", "main")
    return commit(dest, "the release running")


def commit(repo, message):
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "--allow-empty", "-m", message)
    return git(repo, "rev-parse", "HEAD")


def edit(repo, rel, old, new):
    path = repo / rel
    text = path.read_text()
    if text.count(old) != 1:
        raise AssertionError(f"{rel} does not hold {old!r} exactly once")
    path.write_text(text.replace(old, new))


def append(repo, rel, more):
    path = repo / rel
    path.write_text(path.read_text() + more)


def settings(repo, **changes):
    path = repo / "deploy" / "aws" / "pilot-settings.json"
    path.write_text(json.dumps({**json.loads(path.read_text()), **changes}))


def classify(repo, task, kind):
    path = repo / "deploy" / "aws" / "rollout" / "tasks.json"
    data = json.loads(path.read_text())
    data["tasks"][task] = {"class": kind, "why": "a task this selftest adds"}
    path.write_text(json.dumps(data, indent=2))


def run(repo, frm, to, out, *extra, env=None):
    r = subprocess.run([sys.executable, "-I", str(repo / "deploy" / "aws" / "rollout" / "auto_input.py"), frm, to, str(out), *extra],
                       capture_output=True, text=True, env=env)
    return r.returncode, r.stdout, r.stderr


def tool(repo, script, *args):
    r = subprocess.run([sys.executable, "-I", str(repo / "deploy" / "aws" / "rollout" / script), *args], capture_output=True, text=True)
    return r.returncode, (r.stdout + r.stderr).strip()[-400:]


def prepare(repo, base, label, mutate):
    git(repo, "checkout", "-q", "-B", label, base)
    try:
        mutate(repo)
    except (OSError, ValueError, AssertionError, subprocess.CalledProcessError) as e:
        print(f"the {label} fixture: {e}", file=sys.stderr)
        return None
    return commit(repo, label)


def note_problems(lines, notes):
    problems = []
    if any(not ln.startswith("NOTE ") for ln in lines):
        problems.append(f"each line after AUTO should be a NOTE line: {lines[:4]}")
    for name in notes:
        if sum(ln.startswith(f"NOTE {name}: ") for ln in lines) != 1:
            problems.append(f"the NOTE lines lack one for {name!r}: {lines[:6]}")
    if len(lines) != len(set(notes)):
        problems.append(f"the NOTE lines are {len(lines)}, want {len(set(notes))} ({sorted(notes)!r}): {lines[:6]}")
    return problems


def auto(repo, base, tmp, label, mutate, want_class, fields, *extra, notes=()):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    out = tmp / f"{label}.json"
    code, stdout, stderr = run(repo, base, to, out, *extra)
    lines = stdout.splitlines()
    if code != 0 or not lines or lines[0] != f"AUTO {want_class}":
        return [f"want exit 0 and AUTO {want_class}, got exit {code}: {(stdout + stderr).strip()[-400:]}"]
    problems = note_problems(lines[1:], notes)
    try:
        spec = json.loads(out.read_text())
    except (OSError, ValueError) as e:
        return [f"the input file is unreadable: {e}"]
    want = {"from": base, "expected_changed_tasks": ALWAYS, "expected_migrations": {"journal": [], "identity": []}, "expected_new_settings": [],
            "expected_changed_files": [], **STANDING, **fields}
    for key in sorted(set(want) | set(spec)):
        got, exp = spec.get(key), want.get(key)
        if key == "expected_changed_tasks" and isinstance(got, list):
            got, exp = sorted(got), sorted(exp)
        if got != exp:
            problems.append(f"{key} is {json.dumps(got)}, want {json.dumps(exp)}")
    for script, args in (("input.py", [str(out)]), ("tasks.py", [str(out), to])):
        c, said = tool(repo, script, *args)
        if c != 0:
            problems.append(f"{script} refuses the file (exit {c}): {said}")
    return problems


def auto_notes(repo, base, tmp, label, mutate, notes, *extra, want_class="stack"):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    out = tmp / f"{label}.json"
    code, stdout, stderr = run(repo, base, to, out, *extra)
    lines = stdout.splitlines()
    if code != 0 or not lines or lines[0] != f"AUTO {want_class}":
        return [f"want exit 0 and AUTO {want_class} with NOTE lines, got exit {code}: {(stdout + stderr).strip()[-400:]}"]
    problems = note_problems(lines[1:], notes)
    if not out.exists():
        return problems + ["an AUTO run wrote no input file"]
    for script, args in (("input.py", [str(out)]), ("tasks.py", [str(out), to])):
        c, said = tool(repo, script, *args)
        if c != 0:
            problems.append(f"{script} refuses the file (exit {c}): {said}")
    return problems


def plan(repo, base, tmp, label, mutate, want, *extra, exact=False, words=()):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    out = tmp / f"{label}.json"
    code, stdout, stderr = run(repo, base, to, out, *extra)
    problems = []
    lines = stdout.splitlines()
    if code != 3 or not lines or not lines[0].startswith("PLAN "):
        return [f"want exit 3 and a first line starting PLAN, got exit {code}: {(stdout + stderr).strip()[-400:]}"]
    listed = lines[0][len("PLAN "):].split(",")
    got = set(listed)
    if any(not n or " " in n for n in listed) or len(got) != len(listed):
        problems.append(f"the first line should be PLAN and the bare stop names, comma-separated, once each: {lines[0][:400]}")
    if len(lines) != 1 + len(listed) or any(not lines[1 + i].startswith(f"{n}: ") for i, n in enumerate(listed)):
        problems.append(f"each stop name should have one explanation line after the names line, in order, as '<name>: <why>': {stdout[:600]}")
    if exact and got != set(want):
        problems.append(f"the stop names are {sorted(got)}, want exactly {sorted(want)}: {lines[0][:400]}")
    for name in want:
        if not exact and name not in got:
            problems.append(f"the stop names {sorted(got)} lack {name}: {lines[0][:400]}")
    for word in words:
        if word not in stdout:
            problems.append(f"the PLAN answer does not quote {word!r}: {stdout[:400]}")
    if out.exists():
        problems.append("a PLAN run wrote the input file; only an AUTO run may")
    return problems


def exits_2(repo, base, tmp, label, mutate, kept):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    out = tmp / f"{label}.json"
    (repo / kept).write_text(git(repo, "show", f"{base}:{kept}") + "\n")
    try:
        code, stdout, stderr = run(repo, base, to, out)
    finally:
        (repo / kept).unlink()
    if code != 2 or stdout.strip() or not stderr.startswith("FAIL: "):
        return [f"want exit 2, nothing on stdout and a FAIL line, got exit {code}: {(stdout + stderr).strip()[:300]}"]
    return ["an exit-2 run wrote the input file"] if out.exists() else []


def nothing(repo):
    return None


def crates(repo):
    append(repo, "crates/fbx-server/src/book.rs", "\n")


def stack_unit(repo):
    edit(repo, "deploy/aws/fbx-pilot.service", "Description=The fbx pilot's Compose stack", "Description=The fbx pilot's Compose stack, renamed")


def chrony(repo):
    append(repo, "deploy/aws/chrony.host.conf", "\n")


def unit_and_chrony(repo):
    stack_unit(repo)
    chrony(repo)


def record_format(repo):
    edit(repo, "crates/fbx-journal/src/record.rs", "pub const RECORD_FORMAT: u64 = 1;", "pub const RECORD_FORMAT: u64 = 2;")




def fresh(repo):
    seen = set()
    for rel in TREE:
        base = repo / rel
        for path in ([base] if base.is_file() else base.rglob("*.rs")):
            seen |= {int(n) for n in re.findall(r"RULE_VERSION_(\d+)", path.read_text())}
    n = next(i for i in range(3, 10000) if i not in seen)
    return f"RULE_VERSION_{n}", f"pub const RULE_VERSION_{n}: u32 = {n};"


V2 = "pub const RULE_VERSION_2: u32 = 2;"
RECORD_RS = "crates/fbx-journal/src/record.rs"
WRITER_RS = "crates/fbx-server/src/writer.rs"


def added_line(repo):
    edit(repo, RECORD_RS, V2, f"{V2}\n{fresh(repo)[1]}")


def added_line_in_writer(repo):
    edit(repo, WRITER_RS, "pub const RULE_VERSION: u32 = 1;", f"pub const RULE_VERSION: u32 = 1;\n{fresh(repo)[1]}")


def added_and_changed(repo):
    edit(repo, RECORD_RS, V2, f"pub const RULE_VERSION_2: u32 = 4;\n{fresh(repo)[1]}")


def changed_value(repo):
    edit(repo, RECORD_RS, V2, "pub const RULE_VERSION_2: u32 = 4;")


def removed_line(repo):
    edit(repo, RECORD_RS, f"{V2}\n", "")


def live_writer_value(repo):
    edit(repo, WRITER_RS, "pub const RULE_VERSION: u32 = 1;", "pub const RULE_VERSION: u32 = 3;")


def added_name_that_exists(repo):
    append(repo, "crates/fbx-journal/src/lib.rs", f"\n{V2}\n")


def added_and_writer_takes_it(repo):
    name = fresh(repo)[0]
    added_line(repo)
    edit(repo, WRITER_RS, "Chain::launch_format_2(generation, now, RULE_VERSION_2, terms)", f"Chain::launch_format_2(generation, now, {name}, terms)")


fresh_name = [""]


def added_line_remembered(repo):
    fresh_name[0] = fresh(repo)[0]
    added_line(repo)


def added_note_quotes(repo, base, tmp, label, mutate):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    word = fresh_name[0]
    code, stdout, stderr = run(repo, base, to, tmp / f"{label}.json")
    lines = [ln for ln in stdout.splitlines() if ln.startswith("NOTE record-format-added: ")]
    if code != 0 or len(lines) != 1 or word not in lines[0]:
        return [f"want exit 0 and one NOTE record-format-added line quoting {word!r}, got exit {code}: {(stdout + stderr).strip()[-400:]}"]
    return []


def launch_terms(repo):
    append(repo, "deploy/aws/launch-terms.sh", "true\n")


def wipe_run(repo):
    edit(repo, "deploy/aws/ansible/pilot.yml", f"    - name: {WIPE_TASK}\n",
         "    - name: Wipe the host\n      ansible.builtin.command:\n        argv: [/opt/fbx/deploy/pilot-wipe.sh]\n\n"
         f"    - name: {WIPE_TASK}\n")
    classify(repo, "Wipe the host", "host")


def open_template(repo):
    edit(repo, "deploy/aws/ansible/pilot-phase.yml",
         "FBX_OPEN_REGISTRATION={{ 'true' if (invites_enforced | default(true)) in [false, 'false'] else 'false' }}", "FBX_OPEN_REGISTRATION=true")


def without_backup_units(repo):
    path = repo / "deploy" / "aws" / "ansible" / "pilot.yml"
    text = path.read_text()
    start = text.index(f"    - name: {BACKUP_TASK}\n")
    end = text.index("    - name: The stack's files\n")
    path.write_text(text[:start] + text[end:])


def check(name, problems):
    results.append((name, problems))


def registry_cases(repo, base, tmp):
    bin_dir = tmp / "bin"
    bin_dir.mkdir()
    aws = bin_dir / "aws"
    aws.write_text(f"#!{sys.executable} -I\n" + '''import json, os, sys
from pathlib import Path
args = sys.argv[1:]
assert args[:5] == ["ecr", "describe-images", "--region", "us-east-1", "--repository-name"]
assert args[6] == "--image-ids" and args[7].startswith("imageTag=")
assert args[8:] == ["--query", "imageDetails[0].imageDigest", "--output", "text"]
answer = json.loads(Path(os.environ["FAKE_ECR"]).read_text()).get(args[5] + ":" + args[7][9:])
if answer is None or answer == "AccessDeniedException":
    print(f"An error occurred ({answer or 'ImageNotFoundException'}) when calling the DescribeImages operation", file=sys.stderr)
    sys.exit(254)
print(answer)
''')
    aws.chmod(0o755)
    registry = tmp / "ecr.json"
    env = {**os.environ, "PATH": f"{bin_dir}:{os.environ['PATH']}", "FAKE_ECR": str(registry)}
    docs = prepare(repo, base, "registry-docs", lambda r: (r / "registry-note.txt").write_text("release notes\n"))
    page = prepare(repo, base, "registry-page", lambda r: append(r, "deploy/front/site/app.js", "\n"))
    to = prepare(repo, page, "registry-stack", lambda r: (r / "registry-note.txt").write_text("release notes\n"))
    old, new = "sha256:" + "a" * 64, "sha256:" + "b" * 64
    holds = {f"fbx-{name}:{base}": old for name in ("exchange", "minio", "chrony", "front", "postgres")}
    above_stack = {f"fbx-front:{page}": new, f"fbx-front:{to}": old}
    for name, target, images, expected, front in (
        ("a_registry_reuse_with_no_input_changes_expects_no_restart", docs, holds, [], None),
        ("a_missing_prior_image_with_unchanged_inputs_expects_a_stack_restart", to,
         {**holds, **above_stack, f"fbx-minio:{base}": None}, [*ALWAYS, PAGE_TASK], page),
        ("an_already_published_exchange_digest_change_expects_a_stack_restart", docs,
         {**holds, f"fbx-exchange:{docs}": new}, ALWAYS, None),
        ("a_held_target_front_equal_to_host_env_only_expects_page_removal_and_reload", to,
         {**holds, **above_stack}, [PAGE_TASK, "Restart the stack"], page),
        ("an_unchanged_front_reuses_the_live_page_digest_when_the_target_tag_is_absent", to,
         {**holds, f"fbx-front:{page}": old}, [PAGE_TASK, "Restart the stack"], page),
        ("an_ecr_access_error_refuses_the_input", to,
         {**holds, **above_stack, f"fbx-exchange:{base}": "AccessDeniedException"}, None, page),
    ):
        out = tmp / f"{name}.json"
        registry.write_text(json.dumps(images))
        extra = ("--page-live",) if front else ()
        code, stdout, stderr = run(repo, base, target, out, "--registry", *extra,
                                   env={**env, "FBX_PILOT_FRONT_RELEASE": front or ""})
        if expected is None:
            check(name, [] if code == 2 and "AccessDeniedException" in stderr and not out.exists()
                  else [f"want exit 2 with an ECR error and no input, got exit {code}: {stdout}{stderr}".strip()])
            continue
        if code != 0 or stdout.splitlines() != ["AUTO stack"] or not out.exists():
            check(name, [f"want exit 0 and AUTO stack, got exit {code}: {stdout}{stderr}".strip()])
            continue
        got = json.loads(out.read_text())["expected_changed_tasks"]
        check(name, [] if sorted(got) == sorted(expected) else [f"expected_changed_tasks is {got}, want {expected}"])


APPROVALS = "deploy/aws/rollout/approved-stops.json"
MAIN_RS = "crates/fbx-api/src/main.rs"
GRANT = "psql -c 'GRANT EXECUTE ON FUNCTION fbx_append_format_3_s1(bigint, text[]) TO fbx_writer'"


def canon(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def digest(stop, parts):
    return hashlib.sha256(canon({"stop": stop, "evidence": sorted(parts, key=canon)}).encode()).hexdigest()


def setting_part(key, was, now):
    return {"kind": "setting", "key": key, "was": was, "now": now}


def file_part(repo, rel):
    return {"kind": "file", "path": rel, "sha256": hashlib.sha256((repo / rel).read_bytes()).hexdigest()}


def days_ago(n):
    return (datetime.date.today() - datetime.timedelta(days=n)).isoformat()


def approve(repo, stop, sha, date=None, reason="the owner approved this change"):
    path = repo / APPROVALS
    held = json.loads(path.read_text()) if path.exists() else []
    held.append({"stop": stop, "evidence_sha256": sha, "date": date or days_ago(0), "reason": reason, "rehearsal": "selftest run 1"})
    path.write_text(json.dumps(held, indent=2) + "\n")


def switch_on(repo):
    settings(repo, format3_switch=True)


def switch_digest():
    return digest("format-switch", [setting_part("format3_switch", False, True)])


def approved_note(repo, base, tmp, label, mutate, line):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    out = tmp / f"{label}.json"
    code, stdout, stderr = run(repo, base, to, out)
    lines = stdout.splitlines()
    if code != 0 or not lines or lines[0] != "AUTO stack":
        return [f"want exit 0 and AUTO stack, got exit {code}: {(stdout + stderr).strip()[-400:]}"]
    if lines.count(line) != 1:
        return [f"want exactly one line {line!r}, got {lines}"]
    for script, args in (("input.py", [str(out)]), ("tasks.py", [str(out), to])):
        c, said = tool(repo, script, *args)
        if c != 0:
            return [f"{script} refuses the file (exit {c}): {said}"]
    return []


def evidence_lines(repo, base, to):
    r = subprocess.run([sys.executable, "-I", str(repo / "deploy" / "aws" / "rollout" / "auto_input.py"), "--evidence", base, to], capture_output=True, text=True)
    return r.returncode, r.stdout.splitlines(), r.stderr


def evidence_cases(repo, base, tmp):
    to = prepare(repo, base, "evidence", switch_on)
    code, lines, err = evidence_lines(repo, base, to)
    want = f"EVIDENCE format-switch {switch_digest()}"
    check("the_evidence_flag_prints_the_hash_of_a_pending_stop_as_the_runbook_defines_it",
          [] if code == 0 and lines[:1] == [want] else [f"want exit 0 and first line {want!r}, got exit {code}: {lines[:3]} {err[-200:]}"])
    code, lines, err = evidence_lines(repo, base, prepare(repo, base, "evidence-none", crates))
    check("the_evidence_flag_prints_nothing_for_a_range_with_no_approvable_stop",
          [] if code == 0 and lines == [] else [f"want exit 0 and no lines, got exit {code}: {lines[:3]} {err[-200:]}"])
    terms = prepare(repo, base, "evidence-terms", launch_terms)
    code, lines, err = evidence_lines(repo, base, terms)
    want = f"EVIDENCE launch-terms {digest('launch-terms', [file_part(repo, 'deploy/aws/launch-terms.sh')])}"
    check("the_evidence_of_a_launch_terms_stop_is_the_hash_of_each_changed_file",
          [] if code == 0 and lines[:1] == [want] else [f"want {want!r}, got exit {code}: {lines[:3]} {err[-200:]}"])
    record = prepare(repo, base, "evidence-record", record_format)
    code, lines, err = evidence_lines(repo, base, record)
    old, new = "pub const RECORD_FORMAT: u64 = 1;", "pub const RECORD_FORMAT: u64 = 2;"
    part = {"kind": "lines", "removed": [f"crates/fbx-journal/src/record.rs:{old}"], "added": [f"crates/fbx-journal/src/record.rs:{new}"]}
    want = f"EVIDENCE record-format {digest('record-format', [part])}"
    check("the_evidence_of_a_record_format_stop_is_its_removed_and_added_declaration_lines",
          [] if code == 0 and lines[:1] == [want] else [f"want {want!r}, got exit {code}: {lines[:3]} {err[-200:]}"])


def garbage(repo, base, tmp):
    to = prepare(repo, base, "ap-garbage", lambda r: (r / APPROVALS).write_text("{not json"))
    out = tmp / "ap-garbage.json"
    code, stdout, stderr = run(repo, base, to, out)
    if code != 2 or stdout.strip() or not stderr.startswith("FAIL: ") or out.exists():
        return [f"want exit 2, nothing on stdout and a FAIL line, got exit {code}: {(stdout + stderr).strip()[:300]}"]
    return []


FAKE_GH = '''import fnmatch, json, os, subprocess, sys
args = sys.argv[1:]
def die(message):
    print(message, file=sys.stderr)
    sys.exit(1)
if len(args) < 2 or args[0] != "api" or not args[1].startswith("repos/{owner}/{repo}/"):
    die("gh: this stand-in takes api repos/{owner}/{repo}/... only")
rest = args[2:]
if rest not in ([], ["--paginate", "--jq", ".[] | tojson"]):
    die("gh: unknown flag " + " ".join(rest))
answers = json.load(open(os.environ["FAKE_GH"]))
head = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
for pattern, answer in answers.items():
    if fnmatch.fnmatch(args[1], pattern):
        break
else:
    die("gh: Not Found (HTTP 404)")
if "error" in answer:
    die(answer["error"])
if "raw" in answer:
    print(answer["raw"])
    sys.exit(0)
body = json.loads(json.dumps(answer["body"]).replace("@HEAD", head))
if rest:
    for item in body:
        print(json.dumps(item))
else:
    print(json.dumps(body))
'''
OWNER = "rahulgurjar1983"
APPROVALS_PY = "deploy/aws/rollout/approvals.py"
PULLS = "repos/{owner}/{repo}/pulls/7"
MERGED_AT = "2027-01-01T00:00:00Z"


def review(login=OWNER, state="APPROVED", commit="@HEAD"):
    return {"user": {"login": login}, "state": state, "commit_id": commit, "submitted_at": MERGED_AT}


def gh_world(reviews=None, author="builder-bot", head="@HEAD", merged=None, listed=None, **answers):
    pull = {"user": {"login": author}, "head": {"sha": head}, "merged_at": merged, "base": {"ref": "main"}}
    world = {PULLS: {"body": pull}, PULLS + "/reviews": {"body": [review()] if reviews is None else reviews},
             "repos/{owner}/{repo}/commits/*/pulls": {"body": [{**pull, "number": 7, "merged_at": MERGED_AT}] if listed is None else listed}}
    for path, answer in answers.items():
        world[{"pull": PULLS, "reviews_answer": PULLS + "/reviews", "commit_pulls": "repos/{owner}/{repo}/commits/*/pulls"}[path]] = answer
    return world


def gh_set(world):
    Path(os.environ["FAKE_GH"]).write_text(json.dumps(world))


def gh_install(tmp):
    bin_dir = tmp / "gh-bin"
    bin_dir.mkdir(exist_ok=True)
    fake = bin_dir / "gh"
    fake.write_text(f"#!{sys.executable} -I\n{FAKE_GH}")
    fake.chmod(0o755)
    os.environ["PATH"] = f"{bin_dir}:{os.environ['PATH']}"
    os.environ["FAKE_GH"] = str(tmp / "fake-gh.json")
    os.environ["FBX_APPROVAL_PR"] = "7"
    gh_set(gh_world())


def real_money(repo):
    edit(repo, "deploy/aws/launch-terms.sh", "BTC/bitcoin-testnet4", "BTC/bitcoin")


def faucet_off(repo):
    edit(repo, "deploy/aws/launch-terms.sh", '"faucet_assets": ["USDT"]', '"faucet_assets": []')


def phase_production(repo):
    edit(repo, "deploy/aws/pilot-rollout.sh", 'FBX_PILOT_PHASE=certification bash "$here/pilot-play.sh"', 'FBX_PILOT_PHASE=production bash "$here/pilot-play.sh"')


def environment_production(repo):
    edit(repo, "deploy/aws/ansible/host.yml", "FBX_ENVIRONMENT=certification", "FBX_ENVIRONMENT=production")


def switch_approved(r):
    switch_on(r)
    approve(r, "format-switch", switch_digest())


def not_reviewed(repo, base, tmp, label, world, mutate=switch_approved, deploy=False, words=(), names=("format-switch", "approval-not-reviewed")):
    gh_set(world)
    saved = os.environ.pop("FBX_APPROVAL_PR") if deploy else None
    try:
        return plan(repo, base, tmp, label, mutate, list(names), exact=True, words=words)
    finally:
        gh_set(gh_world())
        if saved:
            os.environ["FBX_APPROVAL_PR"] = saved


def pilot_stage_cases(repo, base, money, tmp):
    stage = f"NOTE approved-stop format-switch: the owner approved this change (approved {days_ago(0)}) (pilot stage: no owner review)"
    unreviewed = gh_world(reviews=[])
    gh_set(unreviewed)
    check("at_pilot_stage_an_exact_entry_with_no_review_passes_as_a_note_that_says_so",
          approved_note(repo, base, tmp, "ps-ok", switch_approved, stage))
    check("at_pilot_stage_an_exact_entry_passes_at_deploy_time_with_no_pull_request_found",
          deploy_mode(approved_note, repo, base, tmp, "ps-deploy", switch_approved, stage, world=gh_world(reviews=[], listed=[])))
    check("at_pilot_stage_an_exact_entry_passes_without_the_gh_cli",
          no_gh(approved_note, repo, base, tmp, "ps-no-gh", switch_approved, stage))
    check("at_pilot_stage_a_change_with_no_entry_still_blocks",
          plan(repo, base, tmp, "ps-none", switch_on, ["format-switch"], exact=True))
    check("at_pilot_stage_an_entry_with_the_wrong_hash_still_blocks",
          plan(repo, base, tmp, "ps-wrong", lambda r: (switch_on(r), approve(r, "format-switch", "0" * 64)), ["format-switch", "approval-without-change"], exact=True))
    check("at_pilot_stage_an_entry_older_than_fourteen_days_still_blocks",
          plan(repo, base, tmp, "ps-old", lambda r: (switch_on(r), approve(r, "format-switch", switch_digest(), date=days_ago(15))), ["format-switch"], exact=True,
               words=("outside the 14 days an approval lasts",)))
    check("a_change_that_turns_real_money_on_is_a_launch_terms_stop_that_needs_the_reviewed_approval",
          not_reviewed(repo, base, tmp, "ps-turn-on", unreviewed,
                       mutate=lambda r: (real_money(r), approve(r, "launch-terms", digest("launch-terms", [file_part(r, "deploy/aws/launch-terms.sh")]))),
                       names=("launch-terms", "approval-not-reviewed"), words=("no approving review",)))
    gh_set(gh_world())
    check("a_change_that_turns_real_money_on_passes_as_a_plain_note_with_the_owner_review",
          approved_note(repo, base, tmp, "ps-turn-on-ok",
                        lambda r: (real_money(r), approve(r, "launch-terms", digest("launch-terms", [file_part(r, "deploy/aws/launch-terms.sh")]))),
                        f"NOTE approved-stop launch-terms: the owner approved this change (approved {days_ago(0)})"))
    gh_set(unreviewed)
    for name, declare in (("a_head_with_a_real_money_rail", real_money), ("a_head_with_the_faucet_off", faucet_off),
                          ("a_head_that_runs_the_production_phase", phase_production), ("a_head_that_sets_the_production_environment", environment_production)):
        held = prepare(repo, base, f"ps-{name[:20]}", declare)
        check(f"{name}_needs_the_owner_review_for_the_same_entry",
              not_reviewed(repo, held, tmp, f"ps-rv-{name[:18]}", unreviewed, words=("no approving review",)))
    gh_set(gh_world())


def no_gh(fn, repo, base, tmp, label, mutate, line):
    saved = os.environ["PATH"]
    (tmp / "empty-bin").mkdir(exist_ok=True)
    os.environ["PATH"] = str(tmp / "empty-bin")
    if not (tmp / "empty-bin" / "git").exists():
        (tmp / "empty-bin" / "git").symlink_to(shutil.which("git", path=saved))
    try:
        return fn(repo, base, tmp, label, mutate, line)
    finally:
        os.environ["PATH"] = saved


def review_cases(repo, base, tmp):
    note = f"NOTE approved-stop format-switch: the owner approved this change (approved {days_ago(0)})"
    cases = (
        ("approved_by_someone_who_is_not_a_code_owner", gh_world(reviews=[review("builder-bot-2")]), ("no approving review counts", "not a code owner")),
        ("approved_by_the_author_of_the_pull_request", gh_world(reviews=[review(OWNER)], author=OWNER), ("author",)),
        ("approved_on_an_older_commit", gh_world(reviews=[review(commit="0" * 40)]), ("older commit than the head commit",)),
        ("a_dismissed_review", gh_world(reviews=[review(state="DISMISSED")]), ("no approving review",)),
        ("an_approval_followed_by_a_change_request", gh_world(reviews=[review(), review(state="CHANGES_REQUESTED")]), ("no approving review",)),
        ("only_a_comment", gh_world(reviews=[review(state="COMMENTED")]), ("no approving review",)),
        ("no_review_at_all", gh_world(reviews=[]), ("no approving review",)),
        ("a_pull_request_head_that_is_not_the_range_head", gh_world(head="1" * 40), ("is not the range head",)),
        ("an_api_error_on_the_pull_request", gh_world(pull={"error": "gh: HTTP 502"}), ("502",)),
        ("an_api_error_on_the_reviews", gh_world(reviews_answer={"error": "gh: HTTP 500"}), ("500",)),
        ("an_answer_that_is_not_json", gh_world(pull={"raw": "<html>"}), ("answer is not JSON",)),
        ("an_answer_of_the_wrong_shape", gh_world(pull={"body": {"user": 1}}), ("unexpected shape",)),
    )
    for name, world, words in cases:
        check(f"an_approval_reviewed_as_{name}_blocks_as_approval_not_reviewed",
              not_reviewed(repo, base, tmp, f"rv-{name[:24]}", world, words=words))
    check("an_approval_the_owner_reviewed_on_the_head_commit_passes_as_a_note",
          approved_note(repo, base, tmp, "rv-ok", switch_approved, note))
    check("an_approval_without_the_gh_cli_blocks_as_approval_not_reviewed",
          missing_gh(repo, base, tmp))
    check("a_code_owner_added_by_the_same_pull_request_does_not_count",
          not_reviewed(repo, base, tmp, "rv-own-owner", gh_world(reviews=[review("builder-bot-2")]),
                       mutate=lambda r: (switch_approved(r), append(r, ".github/CODEOWNERS", "/deploy/aws/rollout/approved-stops.json @builder-bot-2\n")),
                       words=("not a code owner",), names=("format-switch", "approval-not-reviewed", "approval-rules")))
    no_owners = prepare(repo, base, "rv-no-owners", lambda r: (r / ".github" / "CODEOWNERS").unlink())
    check("a_base_without_a_code_owner_for_the_approval_file_blocks_every_approval",
          plan(repo, no_owners, tmp, "rv-no-owners-range", switch_approved, ["format-switch", "approval-not-reviewed"], exact=True, words=("code owner",)))
    check("a_merged_pull_request_found_from_the_commit_that_added_the_entry_passes_at_deploy_time",
          deploy_mode(approved_note, repo, base, tmp, "rv-deploy-ok", switch_approved, note, world=gh_world(merged=MERGED_AT)))
    for name, world, words in (
        ("a_commit_with_no_pull_request", gh_world(listed=[], merged=MERGED_AT), ("no merged pull request",)),
        ("an_api_error_while_finding_the_pull_request", gh_world(commit_pulls={"error": "gh: HTTP 403"}), ("403",)),
        ("a_pull_request_that_was_never_merged", gh_world(listed=[{"number": 7, "merged_at": None, "base": {"ref": "main"}, "user": {"login": "builder-bot"}, "head": {"sha": "@HEAD"}}]),
         ("no merged pull request",)),
        ("a_merged_pull_request_with_no_owner_review", gh_world(reviews=[], merged=MERGED_AT), ("no approving review",)),
    ):
        check(f"at_deploy_time_{name}_blocks_as_approval_not_reviewed",
              not_reviewed(repo, base, tmp, f"rv-dep-{name[:18]}", world, deploy=True, words=words))
    gh_set(gh_world())


def deploy_mode(fn, repo, base, tmp, label, mutate, line, world):
    gh_set(world)
    saved = os.environ.pop("FBX_APPROVAL_PR")
    try:
        return fn(repo, base, tmp, label, mutate, line)
    finally:
        os.environ["FBX_APPROVAL_PR"] = saved
        gh_set(gh_world())


def missing_gh(repo, base, tmp):
    saved = os.environ["PATH"]
    (tmp / "empty-bin").mkdir(exist_ok=True)
    os.environ["PATH"] = str(tmp / "empty-bin")
    if not (tmp / "empty-bin" / "git").exists():
        (tmp / "empty-bin" / "git").symlink_to(shutil.which("git", path=saved))
    try:
        return plan(repo, base, tmp, "rv-no-gh", switch_approved, ["format-switch", "approval-not-reviewed"], exact=True, words=("could not run gh",))
    finally:
        os.environ["PATH"] = saved


def owner_swap(repo):
    edit(repo, ".github/CODEOWNERS", "/deploy/aws/rollout/approved-stops.json @rahulgurjar1983", "/deploy/aws/rollout/approved-stops.json @builder-bot-2")


def rules_digest():
    part = {"kind": "owners", "path": APPROVALS, "was": ["rahulgurjar1983"], "now": ["builder-bot-2"]}
    return digest("approval-rules", [part])


def rules_cases(repo, base, tmp):
    swap_approved = lambda r: (owner_swap(r), approve(r, "approval-rules", rules_digest()))
    check("a_pull_request_that_names_another_code_owner_is_an_approval_rules_stop",
          plan(repo, base, tmp, "rl-swap", owner_swap, ["approval-rules"], exact=True))
    gh_set(gh_world(reviews=[review("builder-bot-2")]))
    check("a_code_owner_change_approved_by_the_login_it_names_blocks",
          plan(repo, base, tmp, "rl-self", swap_approved, ["approval-rules", "approval-not-reviewed"], exact=True, words=("not a code owner",)))
    gh_set(gh_world())
    check("a_code_owner_change_approved_by_the_code_owner_on_the_base_side_passes_as_a_note",
          approved_note(repo, base, tmp, "rl-owner", swap_approved, f"NOTE approved-stop approval-rules: the owner approved this change (approved {days_ago(0)})"))
    check("an_edit_of_the_approval_verifier_is_an_approval_rules_stop",
          plan(repo, base, tmp, "rl-verifier", lambda r: edit(r, APPROVALS_PY, "APPROVAL_DAYS = 14", "APPROVAL_DAYS = 30"), ["approval-rules"], exact=True))
    check("a_rewording_comment_in_the_code_owners_file_is_no_stop",
          auto_notes(repo, base, tmp, "rl-comment", lambda r: append(r, ".github/CODEOWNERS", "# the owner reviews the approval file\n"), (), want_class="page"))
    check("a_code_owner_line_for_the_code_owners_file_that_drops_the_owner_is_an_approval_rules_stop",
          plan(repo, base, tmp, "rl-drop", lambda r: edit(r, ".github/CODEOWNERS", "/.github/CODEOWNERS @rahulgurjar1983\n", ""), ["approval-rules"], exact=True))
    bare = prepare(repo, base, "rl-bare", lambda r: (r / APPROVALS_PY).unlink())
    check("a_range_whose_base_has_no_approval_rules_yet_is_not_an_approval_rules_stop",
          auto_notes(repo, bare, tmp, "rl-intro", lambda r: (r / APPROVALS_PY).write_text(git(r, "show", f"{base}:{APPROVALS_PY}") + "\n"), ()))


def approval_cases(repo, base, tmp):
    gh_install(tmp)
    note = f"NOTE approved-stop %s: the owner approved this change (approved {days_ago(0)}) (pilot stage: no owner review)"
    check("an_exact_approval_lets_the_format_switch_stop_through_as_a_note",
          approved_note(repo, base, tmp, "ap-exact", lambda r: (switch_on(r), approve(r, "format-switch", switch_digest())), note % "format-switch"))
    check("an_exact_approval_of_a_launch_terms_change_lets_it_through_as_a_note",
          approved_note(repo, base, tmp, "ap-terms",
                        lambda r: (launch_terms(r), approve(r, "launch-terms", digest("launch-terms", [file_part(r, "deploy/aws/launch-terms.sh")]))), note % "launch-terms"))
    record_part = {"kind": "lines", "removed": ["crates/fbx-journal/src/record.rs:pub const RECORD_FORMAT: u64 = 1;"],
                   "added": ["crates/fbx-journal/src/record.rs:pub const RECORD_FORMAT: u64 = 2;"]}
    check("an_exact_approval_of_a_record_format_change_lets_it_through_as_a_note",
          approved_note(repo, base, tmp, "ap-record", lambda r: (record_format(r), approve(r, "record-format", digest("record-format", [record_part]))), note % "record-format"))
    limit = digest("pilot-settings:account_open_max", [setting_part("account_open_max", 20, 30)])
    check("an_approval_of_one_limit_value_does_not_pass_a_different_value",
          plan(repo, base, tmp, "ap-value", lambda r: (settings(r, account_open_max=40), approve(r, "pilot-settings:account_open_max", limit)),
               ["pilot-settings:account_open_max", "approval-without-change"], exact=True))
    phase_on = lambda r: edit(r, "deploy/aws/ansible/pilot-phase.yml", "default(false) | string | lower) == 'true' %}FBX_FORMAT3_SWITCH",
                              "default(true) | string | lower) == 'true' %}FBX_FORMAT3_SWITCH")
    inputs_default = lambda r: edit(r, "deploy/aws/ansible/pilot-inputs.yml", "that: format3_switch is not defined or (format3_switch | string)",
                                    "that: format3_switch is not defined or (format3_switch | default('true') | string)")
    check("an_approval_does_not_cover_an_extra_changed_line_for_the_same_stop",
          plan(repo, base, tmp, "ap-extra-line", lambda r: (switch_on(r), inputs_default(r), approve(r, "format-switch", switch_digest())),
               ["format-switch", "approval-without-change"], exact=True))
    check("an_approval_does_not_cover_an_extra_changed_key",
          plan(repo, base, tmp, "ap-extra-key", lambda r: (switch_on(r), settings(r, account_open_max=30), approve(r, "format-switch", switch_digest())),
               ["pilot-settings:account_open_max"], exact=True))
    check("an_approval_of_a_different_file_hash_does_not_pass_a_launch_terms_change",
          plan(repo, base, tmp, "ap-file", lambda r: (launch_terms(r), approve(r, "launch-terms", "0" * 64)), ["launch-terms", "approval-without-change"], exact=True))
    check("an_approval_older_than_fourteen_days_does_not_pass_the_stop",
          plan(repo, base, tmp, "ap-expired", lambda r: (switch_on(r), approve(r, "format-switch", switch_digest(), date=days_ago(15))), ["format-switch"], exact=True,
               words=("outside the 14 days an approval lasts",)))
    check("an_approval_dated_fourteen_days_ago_still_passes_the_stop",
          approved_note(repo, base, tmp, "ap-fourteen", lambda r: (switch_on(r), approve(r, "format-switch", switch_digest(), date=days_ago(14))),
                        f"NOTE approved-stop format-switch: the owner approved this change (approved {days_ago(14)}) (pilot stage: no owner review)"))
    check("an_approval_alone_changes_nothing_and_blocks",
          plan(repo, base, tmp, "ap-alone", lambda r: approve(r, "format-switch", switch_digest()), ["approval-without-change"], exact=True))
    held = prepare(repo, base, "ap-held", lambda r: approve(r, "format-switch", switch_digest()))
    check("an_approval_already_in_the_release_before_the_range_does_not_pass_a_later_change",
          plan(repo, held, tmp, "ap-later", switch_on, ["format-switch"], exact=True,
               words=("already in the last release and approves nothing again",)))
    check("an_approval_that_matches_nothing_in_the_range_is_reported_as_a_note",
          auto_notes(repo, held, tmp, "ap-unused", crates, ["unused approval"]))
    def rehearsal_docs(r, *more):
        for rel in ("check/journal_rehearsal.py", "check/journal_rehearsal_selftest.py", "docs/pilot-runbook.md", *more):
            (r / rel).parent.mkdir(parents=True, exist_ok=True)
            (r / rel).write_text("changed\n")
    check("a_checks_and_runbook_range_is_a_tooling_release_though_an_unused_approval_is_noted",
          auto_notes(repo, held, tmp, "ap-tooling", rehearsal_docs, ["unused approval"], want_class="tooling"))
    check("a_checks_and_runbook_range_with_a_rust_file_stays_a_stack_release_with_an_unused_approval",
          auto_notes(repo, held, tmp, "ap-tooling-rust", lambda r: (rehearsal_docs(r), crates(r)), ["unused approval"], want_class="stack"))
    check("an_approval_for_a_stop_that_has_no_evidence_is_invalid_and_the_stop_still_blocks",
          plan(repo, base, tmp, "ap-wipe", lambda r: (wipe_run(r), approve(r, "wipe", "1" * 64)), ["wipe", "approval-invalid"]))
    check("an_approval_file_that_is_not_json_exits_2",
          garbage(repo, base, tmp))
    check("an_approval_entry_with_a_missing_field_is_invalid",
          plan(repo, base, tmp, "ap-field", lambda r: (r / APPROVALS).write_text(json.dumps([{"stop": "format-switch", "date": days_ago(0)}])), ["approval-invalid"], exact=True))
    for name, label, mutate in (
        ("a_play_input_rule_that_gives_the_format_switch_a_value_is_a_format_switch_stop", "place-inputs", inputs_default),
        ("the_play_script_taking_a_different_format_switch_value_is_a_format_switch_stop", "place-play-sh",
         lambda r: edit(r, "deploy/aws/pilot-play.sh", "^format3_switch=(true|false)$", "^format3_switch=(true|false|yes)$")),
        ("the_server_reading_the_format_switch_variable_with_a_new_default_is_a_format_switch_stop", "place-server",
         lambda r: edit(r, MAIN_RS, 'FBX_FORMAT3_SWITCH")?.as_deref() {\n                None | Some("false") => false,\n                Some("true") => true,',
                        'FBX_FORMAT3_SWITCH")?.as_deref() {\n                None | Some("true") => true,\n                Some("false") => false,')),
        ("a_new_reader_of_the_format_switch_variable_in_the_server_crate_is_a_format_switch_stop", "place-new-reader",
         lambda r: append(r, "crates/fbx-server/src/book.rs", '\nconst SWITCH: &str = "FBX_FORMAT3_SWITCH";\n')),
    ):
        check(name, plan(repo, base, tmp, label, mutate, ["format-switch"], exact=True))
    check("a_play_template_that_defaults_the_format_switch_on_is_a_format_switch_stop_no_approval_can_clear",
          plan(repo, base, tmp, "place-phase", lambda r: (phase_on(r), approve(r, "format-switch", digest("format-switch", []))),
               ["format-switch", "unclassifiable-settings", "approval-without-change"], exact=True))
    check("the_compose_file_giving_the_format_switch_a_value_is_a_format_switch_stop",
          plan(repo, base, tmp, "place-compose", lambda r: edit(r, "deploy/aws/compose.pilot.yaml", "      FBX_FORMAT3_SWITCH:\n", '      FBX_FORMAT3_SWITCH: "true"\n'), ["format-switch"]))
    check("the_compose_file_giving_the_format2_step_a_value_is_a_format_switch_stop",
          plan(repo, base, tmp, "place-compose-step", lambda r: edit(r, "deploy/aws/compose.pilot.yaml", "      FBX_FORMAT2_STEP:\n", '      FBX_FORMAT2_STEP: "true"\n'), ["format-switch"]))
    check("a_new_reader_of_the_format2_step_variable_in_the_server_crate_is_a_format_switch_stop",
          plan(repo, base, tmp, "place-step-reader", lambda r: append(r, "crates/fbx-server/src/book.rs", '\nconst STEP: &str = "FBX_FORMAT2_STEP";\n'), ["format-switch"], exact=True))
    check("a_comment_in_the_server_crate_that_names_the_format_switch_is_no_stop",
          auto_notes(repo, base, tmp, "place-comment", lambda r: edit(r, MAIN_RS, "`FBX_FORMAT3_SWITCH`, `true` or `false` (default `false`)", "`FBX_FORMAT3_SWITCH`, `true` or `false` (the default is `false`)"), ()))
    check("a_play_task_that_writes_the_reader_floor_is_a_writer_path_stop",
          plan(repo, base, tmp, "writer-floor",
               lambda r: append(r, "deploy/aws/rollout/host/disk.sh", "docker exec fbx-postgres-1 psql -d journal -c 'INSERT INTO schema_floor VALUES (28)'\n"),
               ["writer-path"], exact=True))
    check("a_host_script_that_grants_the_writer_an_append_function_is_a_writer_path_stop",
          plan(repo, base, tmp, "writer-grant", lambda r: append(r, "deploy/aws/pilot-smoke-cleanup.sh", GRANT + "\n"), ["writer-path"], exact=True))
    grant_part = {"kind": "lines", "removed": [], "added": [f"deploy/aws/rollout/host/disk.sh:{GRANT}"]}
    check("an_exact_approval_lets_a_writer_path_stop_through_as_a_note",
          approved_note(repo, base, tmp, "writer-approved",
                        lambda r: (append(r, "deploy/aws/rollout/host/disk.sh", GRANT + "\n"), approve(r, "writer-path", digest("writer-path", [grant_part]))),
                        note % "writer-path"))
    evidence_cases(repo, base, tmp)
    money = prepare(repo, base, "rm-base", real_money)
    pilot_stage_cases(repo, base, money, tmp)
    review_cases(repo, money, tmp)
    rules_cases(repo, money, tmp)


def committed_approvals_problems():
    path = ROOT / APPROVALS
    try:
        held = json.loads(path.read_text())
    except (OSError, ValueError) as e:
        return [f"{APPROVALS} is not readable JSON: {e}"]
    if not isinstance(held, list):
        return [f"{APPROVALS} should hold a list"]
    problems = []
    for entry in held:
        try:
            age = (datetime.date.today() - datetime.date.fromisoformat(entry["date"])).days
        except (KeyError, TypeError, ValueError):
            problems.append(f"an entry has no readable date: {entry!r}")
            continue
        if age > APPROVAL_DAYS:
            problems.append(f"the approval of {entry.get('stop')} is {age} days old; approvals last {APPROVAL_DAYS} days, remove it")
    return problems


def main():
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        repo = tmp / "repo"
        repo.mkdir()
        base = build(repo)
        check("a_crates_change_deploys_alone_with_the_stack_settings_and_the_restart",
              auto(repo, base, tmp, "crates", crates, "stack", {}))
        check("a_page_change_deploys_alone_as_a_page_release",
              auto(repo, base, tmp, "page", lambda r: append(r, "deploy/front/site/app.js", "\n"), "page", {}))
        def accumulated(r, *more):
            for rel in (".github/workflows/ci.yml", "check/clearing_cases.py", "check/pilot_visitors_selftest.py", "check/site_faq.py", "docs/pilot-runbook.md",
                        "specs/001zzl-more-markets.md"):
                (r / rel).parent.mkdir(parents=True, exist_ok=True)
                (r / rel).write_text("changed\n")
            append(r, "deploy/aws/pilot-ops.sh", "\n")
            append(r, "deploy/front/site/app.js", "\n")
            for rel in more:
                append(r, rel, "\n")
        check("accumulated_ci_check_doc_and_operator_changes_beside_a_page_change_are_a_page_release",
              auto(repo, base, tmp, "page-accumulated", accumulated, "page", {}))
        check("an_accumulated_range_with_a_file_shipped_to_the_host_is_a_stack_release_not_a_page_release",
              auto(repo, base, tmp, "stack-accumulated", lambda r: accumulated(r, "deploy/aws/compose.pilot.yaml"), "stack",
                   {"expected_changed_tasks": ["The stack's files", "The stack's settings", "Restart the stack"], "expected_changed_files": ["compose.pilot.yaml"]}))
        def tooling(r, *more):
            for rel in (".github/workflows/ci.yml", "check/clearing_cases.py", "docs/pilot-runbook.md", "specs/001zzl-more-markets.md"):
                (r / rel).parent.mkdir(parents=True, exist_ok=True)
                (r / rel).write_text("changed\n")
            append(r, "deploy/aws/pilot-ops.sh", "\n")
            for rel in more:
                append(r, rel, "\n")
        check("a_range_of_only_docs_specs_checks_workflows_and_operator_scripts_is_a_tooling_release",
              auto_notes(repo, base, tmp, "tooling", tooling, (), want_class="tooling"))
        check("a_tooling_range_stays_tooling_while_a_page_release_is_live",
              auto_notes(repo, base, tmp, "tooling-page-live", tooling, (), "--page-live", want_class="tooling"))
        check("a_deleted_doc_is_a_tooling_release",
              auto_notes(repo, base, tmp, "tooling-delete", lambda r: (r / "check/pilot_rollout_smoke.py").unlink(), (), want_class="tooling"))
        check("a_tooling_range_with_a_page_file_is_a_page_release",
              auto_notes(repo, base, tmp, "tooling-page", lambda r: tooling(r, "deploy/front/site/app.js"), (), want_class="page"))
        check("a_tooling_range_with_a_crates_file_is_a_stack_release",
              auto_notes(repo, base, tmp, "tooling-crates", lambda r: tooling(r, "crates/fbx-server/src/book.rs"), (), want_class="stack"))
        check("a_tooling_range_with_a_file_shipped_to_the_host_is_a_stack_release",
              auto_notes(repo, base, tmp, "tooling-compose", lambda r: tooling(r, "deploy/aws/compose.pilot.yaml"), (), want_class="stack"))
        check("a_tooling_range_with_an_exchange_image_input_under_check_is_a_stack_release",
              auto_notes(repo, base, tmp, "tooling-binary", lambda r: (tooling(r), (r / "check/production_binary.sh").write_text("changed\n")), (), want_class="stack"))
        check("a_tooling_range_with_a_rollout_script_is_not_a_tooling_release",
              auto_notes(repo, base, tmp, "tooling-rollout", lambda r: tooling(r, "deploy/aws/rollout/compare.py"), (), want_class="stack"))
        check("a_tooling_range_with_the_approval_rules_is_not_a_tooling_release",
              plan(repo, base, tmp, "tooling-rules", lambda r: (tooling(r), edit(r, APPROVALS_PY, "APPROVAL_DAYS = 14", "APPROVAL_DAYS = 30")), ["approval-rules"], exact=True))
        check("a_tooling_range_with_a_sign_up_change_is_a_stack_release_with_its_note",
              auto_notes(repo, base, tmp, "tooling-signup", lambda r: (tooling(r), settings(r, sign_up="invited")), ("sign-up",), want_class="stack"))
        check("a_compose_change_lists_the_stack_files_task_and_the_changed_file",
              auto(repo, base, tmp, "compose", lambda r: append(r, "deploy/aws/compose.pilot.yaml", "\n"), "stack",
                   {"expected_changed_tasks": ["The stack's files", "Restart the stack"], "expected_changed_files": ["compose.pilot.yaml"]}))
        def pin_net(r):
            path = r / "deploy/aws/compose.cert.yaml"
            current = path.read_text().split("  net:\n", 1)[1].splitlines()[0]
            edit(r, str(path.relative_to(r)), f"  net:\n{current}\n",
                 f"  net:\n    image: debian:trixie-slim@sha256:{'b' * 64}\n")

        check("a_pinned_net_image_change_expects_a_stack_reload_and_names_the_exchange_restart",
              auto(repo, base, tmp, "net-pin", pin_net, "stack",
                   {"expected_changed_tasks": ["The stack's files", "Restart the stack"], "expected_changed_files": ["compose.cert.yaml"]},
                   notes=("net-image",)))
        check("a_site_template_change_lists_the_site_task_and_the_front_restart_and_the_caddyfile",
              auto(repo, base, tmp, "site", lambda r: append(r, "deploy/aws/Caddyfile.pilot.j2", "\n"), "stack",
                   {"expected_changed_tasks": ["The pilot's site file", "Restart the front"], "expected_changed_files": ["Caddyfile.pilot"]}))
        check("a_site_template_change_with_a_front_image_change_expects_no_front_restart_because_the_reload_recreates_the_front",
              auto(repo, base, tmp, "site-front", lambda r: (append(r, "deploy/aws/Caddyfile.pilot.j2", "\n"), append(r, "deploy/front/Caddyfile", "\n")), "stack",
                   {"expected_changed_tasks": ["The pilot's site file", "The stack's settings", "Restart the stack"], "expected_changed_files": ["Caddyfile.pilot"]}))
        script_note = ("host-commands:the-visitor-counter-script",)
        unit_note = ("host-commands:the-visitor-counter-unit",)
        counter_script = lambda r: append(r, "deploy/aws/pilot-visitors.py", "\n")
        counter_unit = lambda r: append(r, "deploy/aws/fbx-visitor-count.service", "\n")
        site = lambda r: append(r, "deploy/aws/Caddyfile.pilot.j2", "\n")
        front_image = lambda r: append(r, "deploy/front/Caddyfile", "\n")
        both = lambda *steps: lambda r: [step(r) for step in steps]
        check("a_counter_script_change_alone_lists_the_script_and_the_counter_restart",
              auto(repo, base, tmp, "counter-script", counter_script, "stack",
                   {"expected_changed_tasks": [SCRIPT_TASK, RUNS_TASK]}, notes=script_note))
        check("a_counter_unit_change_alone_lists_the_unit_and_the_counter_restart",
              auto(repo, base, tmp, "counter-unit", counter_unit, "stack",
                   {"expected_changed_tasks": [UNIT_COUNTER_TASK, RUNS_TASK]}, notes=unit_note))
        check("a_counter_script_and_unit_change_together_list_both_and_one_counter_restart",
              auto(repo, base, tmp, "counter-both", both(counter_script, counter_unit), "stack",
                   {"expected_changed_tasks": [SCRIPT_TASK, UNIT_COUNTER_TASK, RUNS_TASK]}, notes=script_note + unit_note))
        check("a_site_file_and_counter_script_change_list_the_site_the_front_restart_and_the_counter_restart",
              auto(repo, base, tmp, "site-script", both(site, counter_script), "stack",
                   {"expected_changed_tasks": ["The pilot's site file", "Restart the front", SCRIPT_TASK, RUNS_TASK],
                    "expected_changed_files": ["Caddyfile.pilot"]}, notes=script_note))
        check("a_site_file_change_with_an_exchange_change_expects_no_front_restart_because_the_reload_recreates_the_front",
              auto(repo, base, tmp, "site-exchange", both(site, crates), "stack",
                   {"expected_changed_tasks": ["The pilot's site file", *ALWAYS], "expected_changed_files": ["Caddyfile.pilot"]}))
        check("a_site_file_counter_script_and_exchange_change_match_the_logged_release_of_12_31_01_03",
              auto(repo, base, tmp, "log-0103", both(site, counter_script, crates), "stack",
                   {"expected_changed_tasks": ["The pilot's site file", SCRIPT_TASK, RUNS_TASK, *ALWAYS],
                    "expected_changed_files": ["Caddyfile.pilot"]}, notes=script_note))
        check("a_site_file_counter_script_and_front_image_change_match_the_logged_release_of_12_31_05_31",
              auto(repo, base, tmp, "log-0531", both(site, counter_script, front_image), "stack",
                   {"expected_changed_tasks": ["The pilot's site file", SCRIPT_TASK, RUNS_TASK, *ALWAYS],
                    "expected_changed_files": ["Caddyfile.pilot"]}, notes=script_note))
        check("a_new_package_in_the_play_expects_the_packages_task_to_change",
              auto(repo, base, tmp, "packages", lambda r: edit(r, "deploy/aws/ansible/pilot-common.yml", "logrotate]", "logrotate, tree]"), "stack",
                   {"expected_changed_tasks": ["Packages"]}, notes=("host-commands:packages",)))
        check("a_wipe_script_copied_to_the_host_answers_auto_with_a_host_commands_note",
              auto_notes(repo, base, tmp, "wipe-copy", lambda r: append(r, "deploy/aws/pilot-wipe.sh", "true\n"),
                         ["host-commands:the-script-that-wipes-the-host-s-state"]))
        check("a_recovery_script_merely_copied_to_the_host_deploys_alone",
              auto(repo, base, tmp, "recovery-copy", lambda r: append(r, "deploy/recovery/recover.sh", "true\n"), "stack",
                   {"expected_changed_tasks": ["The recovery scripts (docs/pilot-runbook.md, Recovery)"]}))
        check("additive_journal_and_identity_migrations_deploy_alone_and_are_listed",
              auto(repo, base, tmp, "additive", lambda r: (
                  (r / "crates/fbx-io/migrations/V25__auto_input_probe.sql").write_text("CREATE TABLE auto_input_probe (id bigint);\n"),
                  (r / "crates/fbx-api/migrations/V11__auto_input_probe.sql").write_text("CREATE TABLE auto_input_probe (id bigint);\n")),
                   "stack", {"expected_migrations": {"journal": [25], "identity": [11]}}))
        check("a_new_placed_setting_deploys_alone_and_is_listed",
              auto(repo, base, tmp, "placed", lambda r: edit(r, "deploy/aws/compose.pilot.yaml", "      FBX_LISTEN: 127.0.0.1:8080\n",
                                                            "      FBX_LISTEN: 127.0.0.1:8080\n      FBX_LEASE_MS: \"5000\"\n"),
                   "stack", {"expected_changed_tasks": ["The stack's files", "Restart the stack"], "expected_changed_files": ["compose.pilot.yaml"],
                             "expected_new_settings": ["FBX_LEASE_MS"]}))
        check("a_setting_the_pilot_overlay_overrides_is_not_new",
              auto(repo, base, tmp, "overridden", lambda r: edit(r, "deploy/compose.yaml", "      FBX_LISTEN: 127.0.0.1:8080\n",
                                                                "      FBX_LISTEN: 127.0.0.1:8080\n      FBX_LEASE_MS: \"5000\"\n"),
                   "stack", {"expected_changed_tasks": ["The stack's files", "Restart the stack"], "expected_changed_files": ["compose.yaml"]}))
        check("a_pass_through_setting_host_env_does_not_set_is_not_new",
              auto(repo, base, tmp, "pass-through", lambda r: edit(r, "deploy/aws/compose.pilot.yaml", "      FBX_LISTEN: 127.0.0.1:8080\n",
                                                                  "      FBX_LISTEN: 127.0.0.1:8080\n      FBX_LEASE_MS:\n"),
                   "stack", {"expected_changed_tasks": ["The stack's files", "Restart the stack"], "expected_changed_files": ["compose.pilot.yaml"]}))
        check("a_setting_under_a_condition_the_standing_settings_do_not_meet_is_not_new",
              auto_notes(repo, base, tmp, "conditional", lambda r: edit(r, "deploy/aws/ansible/pilot-phase.yml", HOST_ENV_ANCHOR,
                                                                         HOST_ENV_ANCHOR + "      {% if order_cap is defined %}FBX_ORDER_CAP={{ order_cap }}\n      {% endif %}\n"),
                         ["host-commands:the-stack-s-settings"]))
        check("a_new_setting_without_a_placement_rule_stops",
              plan(repo, base, tmp, "unplaced", lambda r: edit(r, "deploy/aws/ansible/pilot-phase.yml", HOST_ENV_ANCHOR,
                                                              HOST_ENV_ANCHOR + "      FBX_AUTO_PROBE=1\n"), ["unplaced-setting:FBX_AUTO_PROBE"], exact=True))
        check("a_removed_setting_stops",
              plan(repo, base, tmp, "removed", lambda r: edit(r, "deploy/aws/ansible/pilot-phase.yml", "      FBX_SEAL_INTERVAL_MS={{ seal_interval_ms | default(500) }}\n", ""),
                   ["removed-setting:FBX_SEAL_INTERVAL_MS"], exact=True))
        check("a_settings_template_construct_the_tool_cannot_read_stops",
              plan(repo, base, tmp, "jinja", lambda r: edit(r, "deploy/aws/ansible/pilot-phase.yml", HOST_ENV_ANCHOR,
                                                           HOST_ENV_ANCHOR + "      {% for x in y %}FBX_LOOP=1{% endfor %}\n"), ["unclassifiable-settings"]))
        check("a_non_additive_migration_exception_stops",
              plan(repo, base, tmp, "waived", lambda r: (r / "crates/fbx-io/migrations/V25__waived.sql").write_text(
                  "-- additive: a reviewed exception\nALTER TABLE journal DROP COLUMN auto_input_probe;\n"),
                   ["non-additive-migration:crates/fbx-io/migrations/V25"], exact=True))
        check("a_contract_migration_stops",
              plan(repo, base, tmp, "contract", lambda r: (r / "crates/fbx-api/migrations/V11__contract.sql").write_text(
                  "-- contract: the old column goes\nALTER TABLE api_keys DROP COLUMN auto_input_probe;\nINSERT INTO public.schema_floor (release) VALUES (11);\n"),
                   ["non-additive-migration:crates/fbx-api/migrations/V11"], exact=True))
        check("an_edited_migration_stops",
              plan(repo, base, tmp, "edited", lambda r: append(r, "crates/fbx-io/migrations/V1__journal.sql", "\n"),
                   ["edited-migration:crates/fbx-io/migrations/V1__journal.sql"], exact=True))
        check("a_deleted_migration_stops",
              plan(repo, base, tmp, "deleted", lambda r: (r / "crates/fbx-io/migrations/V23__archive_breach_latch.sql").unlink(),
                   ["edited-migration:crates/fbx-io/migrations/V23__archive_breach_latch.sql"], exact=True))
        check("a_stack_unit_change_answers_auto_with_a_note",
              auto(repo, base, tmp, "unit", stack_unit, "stack",
                   {"expected_changed_tasks": [UNIT_TASK, "Restart the stack"], "expected_changed_files": ["fbx-pilot.service"]}, notes=("stack-unit",)))
        check("an_sshd_change_answers_auto_with_a_note",
              auto_notes(repo, base, tmp, "sshd", lambda r: edit(r, "deploy/aws/ansible/pilot-common.yml", "      PermitRootLogin no\n",
                                                                 "      PermitRootLogin no\n      MaxAuthTries 3\n"), ["sshd"]))
        check("a_chrony_change_answers_auto_with_a_note", auto_notes(repo, base, tmp, "chrony", chrony, ["chrony"]))
        check("a_resolver_change_answers_auto_with_a_note",
              auto_notes(repo, base, tmp, "resolver", lambda r: edit(r, "deploy/aws/ansible/pilot-resolved.yml", "      MulticastDNS=no\n",
                                                                     "      MulticastDNS=no\n      DNSSEC=no\n"), ["resolver"]))
        check("a_host_command_stop_answers_auto_with_a_note",
              auto_notes(repo, base, tmp, "smoke", lambda r: append(r, "deploy/aws/pilot-smoke-cleanup.sh", "true\n"),
                         ["host-commands:the-smoke-and-reset-scripts"]))
        check("a_record_format_change_stops", plan(repo, base, tmp, "format", record_format, ["record-format"], exact=True))
        check("an_added_format_or_rule_version_line_is_a_note_not_a_stop",
              auto_notes(repo, base, tmp, "added", added_line, ["record-format-added"]))
        check("an_added_rule_version_line_beside_the_existing_ones_is_a_note_that_quotes_it",
              added_note_quotes(repo, base, tmp, "added-quoted", added_line_remembered))
        check("a_changed_rule_version_value_stops", plan(repo, base, tmp, "changed-value", changed_value, ["record-format"], exact=True))
        check("a_removed_rule_version_line_stops", plan(repo, base, tmp, "removed-line", removed_line, ["record-format"], exact=True))
        check("an_added_line_in_the_writer_file_stops", plan(repo, base, tmp, "added-writer", added_line_in_writer, ["record-format"], exact=True))
        check("a_changed_live_writer_version_stops", plan(repo, base, tmp, "live-writer", live_writer_value, ["record-format"], exact=True))
        check("an_added_line_with_a_changed_line_stops", plan(repo, base, tmp, "added-changed", added_and_changed, ["record-format"], exact=True))
        check("an_added_line_that_redefines_an_existing_name_stops",
              plan(repo, base, tmp, "added-name", added_name_that_exists, ["record-format"], exact=True))
        check("an_added_line_the_writer_starts_to_use_stops",
              plan(repo, base, tmp, "added-used", added_and_writer_takes_it, ["record-format"], exact=True))
        check("a_launch_terms_change_stops", plan(repo, base, tmp, "terms", launch_terms, ["launch-terms"], exact=True))
        invited = prepare(repo, base, "was-invited", lambda r: settings(r, sign_up="invited"))
        check("opening_sign_up_in_the_settings_is_a_stack_release_with_one_note",
              auto(repo, invited, tmp, "opened", lambda r: settings(r, sign_up="open"), "stack", {}, notes=("sign-up",)))
        check("closing_sign_up_in_the_settings_is_a_stack_release_with_one_note_even_after_a_page_release",
              auto(repo, base, tmp, "closed", lambda r: settings(r, sign_up="invited"), "stack",
                   {"sign_up": "invited", "expected_changed_tasks": [*ALWAYS, PAGE_TASK]}, "--page-live", notes=("sign-up",)))
        check("a_sign_up_neither_open_nor_invited_stops", plan(repo, base, tmp, "signup", lambda r: settings(r, sign_up="everyone"), ["sign-up"], exact=True))
        check("a_changed_standing_limit_stops",
              plan(repo, base, tmp, "limit", lambda r: settings(r, account_open_max=30), ["pilot-settings:account_open_max"], exact=True))
        check("turning_the_format_switch_on_is_a_blocking_format_switch_stop",
              plan(repo, base, tmp, "switch-on", lambda r: settings(r, format3_switch=True), ["format-switch"], exact=True))
        on = prepare(repo, base, "switch-was-on", lambda r: settings(r, format3_switch=True))
        check("turning_the_format_switch_off_again_is_a_blocking_format_switch_stop",
              plan(repo, on, tmp, "switch-off", lambda r: settings(r, format3_switch=False),
                   ["format-switch", "removed-setting:FBX_FORMAT3_SWITCH"], exact=True))
        check("a_format_switch_left_false_is_no_stop",
              auto_notes(repo, base, tmp, "switch-false", lambda r: settings(r, format3_switch=False), ()))
        check("turning_the_format2_step_on_is_a_blocking_format_switch_stop",
              plan(repo, base, tmp, "step-on", lambda r: settings(r, format2_step=True), ["format-switch"], exact=True))
        stepped = prepare(repo, base, "step-was-on", lambda r: settings(r, format2_step=True))
        check("turning_the_format2_step_off_again_is_a_blocking_format_switch_stop",
              plan(repo, stepped, tmp, "step-off", lambda r: settings(r, format2_step=False),
                   ["format-switch", "removed-setting:FBX_FORMAT2_STEP"], exact=True))
        check("a_format2_step_left_false_is_no_stop",
              auto_notes(repo, base, tmp, "step-false", lambda r: settings(r, format2_step=False), ()))
        check("an_unknown_stop_name_blocks", module_reviewed_problems(ROOT)
              + plan(repo, base, tmp, "unknown-extra", lambda r: (stack_unit(r), settings(r, account_open_max=30)),
                     ["pilot-settings:account_open_max"], exact=True))
        check("record_format_with_a_suffix_still_blocks",
              plan(repo, base, tmp, "compressed", lambda r: (stack_unit(r), settings(r, compressed_snapshots=False)),
                   ["record-format:compressed_snapshots", "removed-setting:FBX_COMPRESSED_SNAPSHOTS"], exact=True))
        check("a_task_tasks_json_does_not_class_stops",
              plan(repo, base, tmp, "unclassed", lambda r: edit(r, "deploy/aws/ansible/pilot.yml", f"    - name: {WIPE_TASK}\n",
                                                               "    - name: A task nobody classed\n      ansible.builtin.file:\n        path: /opt/fbx/new\n"
                                                               f"        state: directory\n\n    - name: {WIPE_TASK}\n"),
                   ["unclassed-task:a-task-nobody-classed"]))
        check("a_task_that_runs_the_wipe_stops", plan(repo, base, tmp, "wipe-run", wipe_run, ["wipe"]))
        git(repo, "checkout", "-q", "-B", "no-backup", base)
        without_backup_units(repo)
        no_backup = commit(repo, "a release without the backup units")
        check("first_backup_blocks",
              plan(repo, no_backup, tmp, "first-backup", lambda r: (git(r, "checkout", base, "--", "deploy/aws/ansible/pilot.yml"), stack_unit(r)),
                   ["first-backup"], exact=True))
        check("a_sign_up_opening_still_blocks",
              plan(repo, base, tmp, "open-template", open_template, ["sign-up"]))
        check("sign_up_opened_in_the_compose_overlay_stops",
              plan(repo, base, tmp, "open-compose", lambda r: edit(r, "deploy/aws/compose.pilot-identity.yaml",
                                                                  "FBX_OPEN_REGISTRATION: ${FBX_OPEN_REGISTRATION:-false}", 'FBX_OPEN_REGISTRATION: "true"'), ["sign-up"]))
        check("the_invite_list_dropped_from_the_exchange_stops_as_sign_up",
              plan(repo, base, tmp, "no-invites", lambda r: edit(r, "deploy/aws/compose.pilot-identity.yaml",
                                                                "      FBX_REGISTRATION_INVITES: /run/fbx-invites/invites\n", ""), ["sign-up"]))
        check("a_kratos_registration_change_that_does_not_open_sign_up_stops_as_a_protected_line",
              plan(repo, base, tmp, "kratos-registration", lambda r: edit(r, "deploy/aws/kratos.pilot.yml.j2", "      login_hints: false\n",
                                                                         "      login_hints: true\n"), ["protected-line:kratos-registration"], exact=True,
                   words=("login_hints: false", "login_hints: true")))
        check("a_limit_value_edited_in_the_settings_template_stops_as_a_protected_line",
              plan(repo, base, tmp, "limit-template", lambda r: edit(r, "deploy/aws/ansible/pilot-phase.yml",
                                                                    "FBX_ACCOUNT_OPEN_MAX={{ account_open_max }}", "FBX_ACCOUNT_OPEN_MAX=50"),
                   ["protected-line:account_open_max"], exact=True,
                   words=("FBX_ACCOUNT_OPEN_MAX={{ account_open_max }}", "FBX_ACCOUNT_OPEN_MAX=50")))
        check("the_book_limit_default_edited_in_the_play_stops_as_a_protected_line",
              plan(repo, base, tmp, "book-default", lambda r: edit(r, "deploy/aws/ansible/pilot-inputs.yml", "default(190)", "default(150)"),
                   ["protected-line:book_open_max"], exact=True, words=("default(190)", "default(150)")))
        check("a_changed_invite_enforcement_line_that_keeps_the_list_stops_as_a_protected_line",
              plan(repo, base, tmp, "invites-path", lambda r: edit(r, "deploy/compose.invites.yaml", "/run/fbx-invites/invites", "/run/fbx-invites/list"),
                   ["protected-line:sign-up"], exact=True, words=("/run/fbx-invites/invites", "/run/fbx-invites/list")))
        check("invites_enforced_set_false_in_the_play_stops_as_sign_up",
              plan(repo, base, tmp, "invites-off", lambda r: edit(r, "deploy/aws/ansible/pilot.yml", '    running: "{{ stack_running | default(true) | bool }}"\n',
                                                                 '    running: "{{ stack_running | default(true) | bool }}"\n    invites_enforced: false\n'),
                   ["sign-up", "protected-line:sign-up"], exact=True))
        check("a_neighbouring_key_added_beside_protected_ones_is_not_a_stop",
              auto(repo, base, tmp, "neighbour", lambda r: edit(r, "deploy/aws/pilot-play.sh", "session_lifespan, account_open_max", "session_lifespan, auto_probe, account_open_max"),
                   "stack", {"expected_changed_tasks": []}))
        check("a_kratos_template_change_lists_the_kratos_task_and_its_restart",
              auto(repo, base, tmp, "kratos-template", lambda r: append(r, "deploy/kratos/identity.schema.json", "\n"), "stack",
                   {"expected_changed_tasks": ["Kratos's identity schema and mail templates", "Restart Kratos"]}))
        check("whitespace_around_a_protected_value_is_not_a_stop",
              auto(repo, base, tmp, "whitespace", lambda r: edit(r, "deploy/aws/compose.pilot-identity.yaml", "FBX_OPEN_REGISTRATION: ${FBX_OPEN_REGISTRATION:-false}",
                                                                "FBX_OPEN_REGISTRATION:   ${FBX_OPEN_REGISTRATION:-false}"),
                   "stack", {"expected_changed_tasks": ["The stack's files", "Restart the stack"], "expected_changed_files": ["compose.pilot-identity.yaml"]}))
        check("a_backup_unit_change_answers_auto_with_a_host_commands_note",
              auto_notes(repo, base, tmp, "seal-unit", lambda r: edit(r, "deploy/aws/fbx-seal-secrets.service", "Description=The fbx pilot's sealed secrets copy",
                                                                      "Description=The fbx pilot's sealed secrets copy, renamed"),
                         ["host-commands:the-backup-and-sealing-units"]))
        check("a_script_a_unit_runs_answers_auto_with_a_host_commands_note",
              auto_notes(repo, base, tmp, "seal-script", lambda r: append(r, "deploy/recovery/seal-secrets.sh", "true\n"),
                         ["host-commands:the-recovery-scripts-docs-pilot-runbook-md-recovery"]))
        check("the_backup_script_a_unit_and_the_play_run_answers_auto_with_a_host_commands_note",
              auto_notes(repo, base, tmp, "backup-script", lambda r: append(r, "deploy/database-backup.sh", "true\n"),
                         ["host-commands:the-smoke-and-reset-scripts"]))
        check("a_script_an_executed_script_sources_answers_auto_with_a_host_commands_note",
              auto_notes(repo, base, tmp, "sourced", lambda r: append(r, "deploy/aws/pilot-kratos-admin.sh", "true\n"),
                         ["host-commands:the-smoke-and-reset-scripts"]))
        check("a_changed_body_of_a_read_only_task_answers_auto_with_a_host_commands_note",
              auto_notes(repo, base, tmp, "assert-body", lambda r: edit(r, "deploy/aws/ansible/pilot-inputs.yml", "must name test_expiry_days once,",
                                                                        "must name test_expiry_days exactly once,"),
                         ["host-commands:stack-tf-names-the-test-bucket-s-expiry-once"]))
        check("a_removed_task_answers_auto_with_a_host_commands_note",
              auto_notes(repo, base, tmp, "removed-task", lambda r: edit(r, "deploy/aws/ansible/pilot.yml",
                                                                         "    - name: The recovery directory\n      ansible.builtin.file:\n        path: /opt/fbx/deploy/recovery\n"
                                                                         "        state: directory\n        mode: \"0755\"\n\n", ""),
                         ["host-commands:the-recovery-directory"]))
        check("a_host_script_the_rollout_runs_answers_auto_with_a_host_commands_note",
              auto_notes(repo, base, tmp, "rollout-host", lambda r: append(r, "deploy/aws/rollout/host/disk.sh", "true\n"),
                         ["host-commands:rollout-host-scripts"]))
        check("a_new_migration_the_additive_rule_judges_stops_without_a_marker",
              plan(repo, base, tmp, "unmarked", lambda r: (r / "crates/fbx-io/migrations/V25__unmarked.sql").write_text(
                  "ALTER TABLE journal DROP COLUMN auto_input_probe;\n"), ["non-additive-migration:crates/fbx-io/migrations/V25"], exact=True))
        check("a_deleted_page_file_is_not_a_page_release",
              auto(repo, base, tmp, "page-deleted", lambda r: (r / "deploy/front/site/logo-mono.svg").unlink(), "stack", {}))
        check("a_page_file_deleted_beside_a_page_change_is_not_a_page_release",
              auto(repo, base, tmp, "page-mixed", lambda r: ((r / "deploy/front/site/logo-mono.svg").unlink(),
                                                            append(r, "deploy/front/site/app.js", "\n")), "stack", {}))
        check("a_target_without_pilot_settings_exits_2",
              exits_2(repo, base, tmp, "no-settings", lambda r: (r / "deploy/aws/pilot-settings.json").unlink(), "deploy/aws/pilot-settings.json"))
        check("a_target_without_the_task_classes_exits_2",
              exits_2(repo, base, tmp, "no-classes", lambda r: (r / "deploy/aws/rollout/tasks.json").unlink(), "deploy/aws/rollout/tasks.json"))
        check("a_live_page_release_adds_its_removal_to_a_stack_deploy_and_tasks_py_takes_it",
              auto(repo, base, tmp, "page-live", crates, "stack", {"expected_changed_tasks": [*ALWAYS, PAGE_TASK]}, "--page-live"))
        check("a_live_page_release_and_a_reviewed_stop_go_together",
              auto(repo, base, tmp, "page-live-unit", stack_unit, "stack",
                   {"expected_changed_tasks": [UNIT_TASK, PAGE_TASK, "Restart the stack"], "expected_changed_files": ["fbx-pilot.service"]},
                   "--page-live", notes=("stack-unit",)))
        check("reviewed_stops_are_noted_below_the_auto_line",
              auto_notes(repo, base, tmp, "reviewed-pair", unit_and_chrony, ["stack-unit", "chrony"]))
        check("the_plan_answer_names_each_stop_bare_on_its_first_line_and_explains_each_below",
              plan(repo, base, tmp, "names-line", lambda r: (record_format(r), launch_terms(r)), ["record-format", "launch-terms"], exact=True))
        to = prepare(repo, base, "accept-option", stack_unit)
        if to is None:
            check("the_accept_option_is_refused", ["the accept-option fixture could not be made"])
        else:
            out = tmp / "accept-option.json"
            code, stdout, stderr = run(repo, base, to, out, "--accept", "stack-unit")
            check("the_accept_option_is_refused",
                  [] if code == 2 and not stdout.strip() and stderr.startswith("usage: auto_input.py") and not out.exists()
                  else [f"want exit 2 and usage with nothing written, got exit {code}: {(stdout + stderr).strip()[:300]}"])
        git(repo, "checkout", "-q", "-B", "wipe-names", base)
        wipe_run(repo)
        wipe_to = commit(repo, "wipe names")
        lone = git(repo, "commit-tree", f"{base}^{{tree}}", "-m", "a commit with no parent")
        problems = []
        for label, args in (("no arguments", []), ("two arguments", [base, base]), ("an unknown option", [base, wipe_to, str(tmp / "x.json"), "--allow", "x"]),
                            ("the accept option", [base, wipe_to, str(tmp / "x.json"), "--accept", "record-format"]),
                            ("a from the checkout does not hold", ["5" * 40, wipe_to, str(tmp / "x.json")]),
                            ("the same from and to", [base, base, str(tmp / "x.json")]),
                            ("a to older than from", [wipe_to, base, str(tmp / "x.json")]),
                            ("a from unrelated to to", [lone, wipe_to, str(tmp / "x.json")]),
                            ("a tree, not a commit", [git(repo, "rev-parse", f"{base}^{{tree}}"), wipe_to, str(tmp / "x.json")])):
            code, stdout, stderr = run(repo, *args) if len(args) == 3 else (lambda r: (r.returncode, r.stdout, r.stderr))(
                subprocess.run([sys.executable, "-I", str(repo / "deploy" / "aws" / "rollout" / "auto_input.py"), *args], capture_output=True, text=True))
            if code != 2 or stdout.startswith(("AUTO", "PLAN")) or not stderr.startswith(("usage: auto_input.py", "FAIL: ")):
                problems.append(f"{label} should exit 2 with neither AUTO nor PLAN and say usage or FAIL, got exit {code}: {(stdout + stderr).strip()[:200]}")
        check("usage_errors_unknown_commits_an_empty_range_and_a_from_that_is_not_an_ancestor_exit_2", problems)
        registry_cases(repo, base, tmp)
        approval_cases(repo, base, tmp)
        check("the_committed_approval_file_holds_no_entry_older_than_the_approval_window", committed_approvals_problems())
    failed = 0
    for name, problems in results:
        print(f"{'FAIL' if problems else 'PASS'} {name}" + (f": {'; '.join(problems)}" if problems else ""))
        failed += bool(problems)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
