import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TREE = ["deploy", "Dockerfile", "check/fbx_request.py", "check/migrations_additive.py", "check/ci_release_evidence.py", "check/ci_classes.py",
        "check/ci_classes.toml", "check/pilot_rollout_smoke.py", "crates/fbx-io/migrations", "crates/fbx-api/migrations", "crates/fbx-journal/src",
        "crates/fbx-io/src", "crates/fbx-server/src", "crates/fbx-budget/src"]
GIT_IDENT = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@invalid", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@invalid"}
ALWAYS = ["The stack's settings", "Restart the stack"]
STANDING = {"sign_up": "invited", "account_open_max": 20, "compressed_snapshots": True}
UNIT_TASK = "The stack's unit"
WIPE_TASK = "The script that wipes the host's state"
BACKUP_TASK = "The backup and sealing units"
HOST_ENV_ANCHOR = "      FBX_SECRETS=/opt/fbx/state/secrets\n"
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


def run(repo, frm, to, out, *extra):
    r = subprocess.run([sys.executable, "-I", str(repo / "deploy" / "aws" / "rollout" / "auto_input.py"), frm, to, str(out), *extra],
                       capture_output=True, text=True)
    return r.returncode, r.stdout, r.stderr


def tool(repo, script, *args):
    r = subprocess.run([sys.executable, "-I", str(repo / "deploy" / "aws" / "rollout" / script), *args], capture_output=True, text=True)
    return r.returncode, (r.stdout + r.stderr).strip()[-400:]


def names(line):
    return {reason.split(" ", 1)[0] for reason in line[len("PLAN "):].split("; ")} if line.startswith("PLAN ") else set()


def prepare(repo, base, label, mutate):
    git(repo, "checkout", "-q", "-B", label, base)
    try:
        mutate(repo)
    except (OSError, ValueError, AssertionError, subprocess.CalledProcessError) as e:
        print(f"the {label} fixture: {e}", file=sys.stderr)
        return None
    return commit(repo, label)


def auto(repo, base, tmp, label, mutate, want_class, fields, *extra):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    out = tmp / f"{label}.json"
    code, stdout, stderr = run(repo, base, to, out, *extra)
    problems = []
    if code != 0 or stdout != f"AUTO {want_class}\n":
        return [f"want exit 0 and the one line AUTO {want_class}, got exit {code}: {(stdout + stderr).strip()[-400:]}"]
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


def plan(repo, base, tmp, label, mutate, want, *extra, exact=False):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    out = tmp / f"{label}.json"
    code, stdout, stderr = run(repo, base, to, out, *extra)
    problems = []
    lines = stdout.splitlines()
    if code != 3 or len(lines) != 1 or not lines[0].startswith("PLAN "):
        return [f"want exit 3 and one line starting PLAN, got exit {code}: {(stdout + stderr).strip()[-400:]}"]
    got = names(lines[0])
    if exact and got != set(want):
        problems.append(f"the stop names are {sorted(got)}, want exactly {sorted(want)}: {lines[0][:400]}")
    for name in want:
        if not exact and name not in got:
            problems.append(f"the stop names {sorted(got)} lack {name}: {lines[0][:400]}")
    if out.exists():
        problems.append("a PLAN run wrote the input file; only an AUTO run may")
    return problems


def refused(repo, base, tmp, label, mutate, words, *extra):
    to = prepare(repo, base, label, mutate)
    if to is None:
        return [f"the {label} fixture could not be made"]
    out = tmp / f"{label}.json"
    code, stdout, stderr = run(repo, base, to, out, *extra)
    problems = []
    if code != 3 or not stdout.startswith("PLAN ") or len(stdout.splitlines()) != 1:
        return [f"want exit 3 and one PLAN line, got exit {code}: {(stdout + stderr).strip()[-400:]}"]
    for word in words:
        if word not in stdout:
            problems.append(f"the PLAN line does not name {word!r}: {stdout.strip()[:400]}")
    if out.exists():
        problems.append("a refused accept wrote the input file")
    return problems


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


def launch_terms(repo):
    append(repo, "deploy/aws/launch-terms.sh", "true\n")


def wipe_run(repo):
    edit(repo, "deploy/aws/ansible/pilot.yml", f"    - name: {WIPE_TASK}\n",
         "    - name: Wipe the host\n      ansible.builtin.command:\n        argv: [/opt/fbx/deploy/pilot-wipe.sh]\n\n"
         f"    - name: {WIPE_TASK}\n")
    classify(repo, "Wipe the host", "host")


def without_backup_units(repo):
    path = repo / "deploy" / "aws" / "ansible" / "pilot.yml"
    text = path.read_text()
    start = text.index(f"    - name: {BACKUP_TASK}\n")
    end = text.index("    - name: The stack's files\n")
    path.write_text(text[:start] + text[end:])


def check(name, problems):
    results.append((name, problems))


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
        check("a_compose_change_lists_the_stack_files_task_and_the_changed_file",
              auto(repo, base, tmp, "compose", lambda r: append(r, "deploy/aws/compose.pilot.yaml", "\n"), "stack",
                   {"expected_changed_tasks": [*ALWAYS, "The stack's files"], "expected_changed_files": ["compose.pilot.yaml"]}))
        check("a_site_template_change_lists_the_site_task_and_the_caddyfile",
              auto(repo, base, tmp, "site", lambda r: append(r, "deploy/aws/Caddyfile.pilot.j2", "\n"), "stack",
                   {"expected_changed_tasks": [*ALWAYS, "The pilot's site file"], "expected_changed_files": ["Caddyfile.pilot"]}))
        check("a_wipe_script_merely_copied_to_the_host_deploys_alone",
              auto(repo, base, tmp, "wipe-copy", lambda r: append(r, "deploy/aws/pilot-wipe.sh", "true\n"), "stack",
                   {"expected_changed_tasks": [*ALWAYS, WIPE_TASK]}))
        check("a_recovery_script_merely_copied_to_the_host_deploys_alone",
              auto(repo, base, tmp, "recovery-copy", lambda r: append(r, "deploy/recovery/recover.sh", "true\n"), "stack",
                   {"expected_changed_tasks": [*ALWAYS, "The recovery scripts (docs/pilot-runbook.md, Recovery)"]}))
        check("additive_journal_and_identity_migrations_deploy_alone_and_are_listed",
              auto(repo, base, tmp, "additive", lambda r: (
                  (r / "crates/fbx-io/migrations/V25__auto_input_probe.sql").write_text("CREATE TABLE auto_input_probe (id bigint);\n"),
                  (r / "crates/fbx-api/migrations/V11__auto_input_probe.sql").write_text("CREATE TABLE auto_input_probe (id bigint);\n")),
                   "stack", {"expected_migrations": {"journal": [25], "identity": [11]}}))
        check("a_new_placed_setting_deploys_alone_and_is_listed",
              auto(repo, base, tmp, "placed", lambda r: edit(r, "deploy/aws/compose.pilot.yaml", "      FBX_LISTEN: 127.0.0.1:8080\n",
                                                            "      FBX_LISTEN: 127.0.0.1:8080\n      FBX_LEASE_MS: \"5000\"\n"),
                   "stack", {"expected_changed_tasks": [*ALWAYS, "The stack's files"], "expected_changed_files": ["compose.pilot.yaml"],
                             "expected_new_settings": ["FBX_LEASE_MS"]}))
        check("a_setting_the_pilot_overlay_overrides_is_not_new",
              auto(repo, base, tmp, "overridden", lambda r: edit(r, "deploy/compose.yaml", "      FBX_LISTEN: 127.0.0.1:8080\n",
                                                                "      FBX_LISTEN: 127.0.0.1:8080\n      FBX_LEASE_MS: \"5000\"\n"),
                   "stack", {"expected_changed_tasks": [*ALWAYS, "The stack's files"], "expected_changed_files": ["compose.yaml"]}))
        check("a_pass_through_setting_host_env_does_not_set_is_not_new",
              auto(repo, base, tmp, "pass-through", lambda r: edit(r, "deploy/aws/compose.pilot.yaml", "      FBX_LISTEN: 127.0.0.1:8080\n",
                                                                  "      FBX_LISTEN: 127.0.0.1:8080\n      FBX_LEASE_MS:\n"),
                   "stack", {"expected_changed_tasks": [*ALWAYS, "The stack's files"], "expected_changed_files": ["compose.pilot.yaml"]}))
        check("a_setting_under_a_condition_the_standing_settings_do_not_meet_is_not_new",
              auto(repo, base, tmp, "conditional", lambda r: edit(r, "deploy/aws/ansible/pilot-phase.yml", HOST_ENV_ANCHOR,
                                                                 HOST_ENV_ANCHOR + "      {% if order_cap is defined %}FBX_ORDER_CAP={{ order_cap }}\n      {% endif %}\n"),
                   "stack", {}))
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
        check("a_stack_unit_change_stops", plan(repo, base, tmp, "unit", stack_unit, ["stack-unit"], exact=True))
        check("an_sshd_change_stops",
              plan(repo, base, tmp, "sshd", lambda r: edit(r, "deploy/aws/ansible/pilot-common.yml", "      PermitRootLogin no\n",
                                                          "      PermitRootLogin no\n      MaxAuthTries 3\n"), ["sshd"], exact=True))
        check("a_chrony_change_stops", plan(repo, base, tmp, "chrony", chrony, ["chrony"], exact=True))
        check("a_resolver_change_stops",
              plan(repo, base, tmp, "resolver", lambda r: edit(r, "deploy/aws/ansible/pilot-resolved.yml", "      MulticastDNS=no\n",
                                                              "      MulticastDNS=no\n      DNSSEC=no\n"), ["resolver"], exact=True))
        check("a_change_to_the_smoke_cleanup_that_runs_on_the_host_stops",
              plan(repo, base, tmp, "smoke", lambda r: append(r, "deploy/aws/pilot-smoke-cleanup.sh", "true\n"), ["smoke-cleanup"], exact=True))
        check("a_record_format_change_stops", plan(repo, base, tmp, "format", record_format, ["record-format"], exact=True))
        check("a_launch_terms_change_stops", plan(repo, base, tmp, "terms", launch_terms, ["launch-terms"], exact=True))
        check("sign_up_other_than_invited_stops", plan(repo, base, tmp, "signup", lambda r: settings(r, sign_up="open"), ["sign-up"]))
        check("a_changed_standing_limit_stops",
              plan(repo, base, tmp, "limit", lambda r: settings(r, account_open_max=30), ["pilot-settings:account_open_max"], exact=True))
        check("turning_compressed_snapshots_off_stops_as_a_record_format_change",
              plan(repo, base, tmp, "compressed", lambda r: settings(r, compressed_snapshots=False), ["record-format:compressed_snapshots"]))
        check("a_task_tasks_json_does_not_class_stops",
              plan(repo, base, tmp, "unclassed", lambda r: edit(r, "deploy/aws/ansible/pilot.yml", f"    - name: {WIPE_TASK}\n",
                                                               "    - name: A task nobody classed\n      ansible.builtin.file:\n        path: /opt/fbx/new\n"
                                                               f"        state: directory\n\n    - name: {WIPE_TASK}\n"),
                   ["unclassed-task:a-task-nobody-classed"]))
        check("a_task_that_runs_the_wipe_stops", plan(repo, base, tmp, "wipe-run", wipe_run, ["wipe"]))
        git(repo, "checkout", "-q", "-B", "no-backup", base)
        without_backup_units(repo)
        no_backup = commit(repo, "a release without the backup units")
        check("a_release_that_brings_the_backup_units_first_stops_for_the_first_backup",
              plan(repo, no_backup, tmp, "first-backup", lambda r: git(r, "checkout", base, "--", "deploy/aws/ansible/pilot.yml"), ["first-backup"]))
        check("an_accept_equal_to_the_stop_set_deploys_as_a_stack",
              auto(repo, base, tmp, "accept-exact", stack_unit, "stack",
                   {"expected_changed_tasks": [*ALWAYS, UNIT_TASK], "expected_changed_files": ["fbx-pilot.service"]}, "--accept", "stack-unit"))
        check("an_accept_that_is_a_subset_of_the_stop_set_stops",
              refused(repo, base, tmp, "accept-subset", unit_and_chrony, ["chrony", "stack-unit"], "--accept", "stack-unit"))
        check("an_accept_that_is_a_superset_of_the_stop_set_stops",
              refused(repo, base, tmp, "accept-superset", stack_unit, ["chrony", "stack-unit"], "--accept", "stack-unit,chrony"))
        check("an_accept_with_no_stop_set_stops",
              refused(repo, base, tmp, "accept-none", crates, ["stack-unit"], "--accept", "stack-unit"))
        check("a_record_format_change_can_never_be_accepted",
              refused(repo, base, tmp, "accept-format", record_format, ["record-format"], "--accept", "record-format"))
        check("a_launch_terms_change_can_never_be_accepted",
              refused(repo, base, tmp, "accept-terms", launch_terms, ["launch-terms"], "--accept", "launch-terms"))
        check("sign_up_other_than_invited_can_never_be_accepted",
              refused(repo, base, tmp, "accept-signup", lambda r: settings(r, sign_up="open"), ["sign-up"], "--accept", "sign-up"))
        git(repo, "checkout", "-q", "-B", "wipe-names", base)
        wipe_run(repo)
        wipe_to = commit(repo, "wipe names")
        code, stdout, _ = run(repo, base, wipe_to, tmp / "wipe-names.json")
        check("a_task_that_runs_the_wipe_can_never_be_accepted",
              refused(repo, base, tmp, "accept-wipe", wipe_run, ["wipe"], "--accept", ",".join(sorted(names(stdout)))) if code == 3
              else [f"the wipe run should exit 3 before its names can be accepted, got exit {code}: {stdout.strip()[:300]}"])
        problems = []
        for label, args in (("no arguments", []), ("two arguments", [base, base]), ("an unknown option", [base, wipe_to, str(tmp / "x.json"), "--allow", "x"]),
                            ("an empty accept", [base, wipe_to, str(tmp / "x.json"), "--accept", ""]),
                            ("a from the checkout does not hold", ["5" * 40, wipe_to, str(tmp / "x.json")]),
                            ("the same from and to", [base, base, str(tmp / "x.json")])):
            code, stdout, stderr = run(repo, *args) if len(args) == 3 else (lambda r: (r.returncode, r.stdout, r.stderr))(
                subprocess.run([sys.executable, "-I", str(repo / "deploy" / "aws" / "rollout" / "auto_input.py"), *args], capture_output=True, text=True))
            if code != 2 or stdout.startswith(("AUTO", "PLAN")) or not stderr.startswith(("usage: auto_input.py", "FAIL: ")):
                problems.append(f"{label} should exit 2 with neither AUTO nor PLAN and say usage or FAIL, got exit {code}: {(stdout + stderr).strip()[:200]}")
        check("usage_errors_unknown_commits_and_an_empty_range_exit_2", problems)
    failed = 0
    for name, problems in results:
        print(f"{'FAIL' if problems else 'PASS'} {name}" + (f": {'; '.join(problems)}" if problems else ""))
        failed += bool(problems)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
