import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_play as play

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
DONE = [{"argv": ["ps", "-aq"], "terms": False, "key": False, "unit_new": True},
        {"argv": ["compose", "-p", "fbx", "up", "-d"], "terms": True, "key": True, "unit_new": True}]
BECH32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
GENERATOR = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)


def bech32(hrp, payload):
    values = [BECH32.index(c) for c in payload]

    def polymod(seq):
        chk = 1
        for value in seq:
            top = chk >> 25
            chk = (chk & 0x1FFFFFF) << 5 ^ value
            for i in range(5):
                chk ^= GENERATOR[i] if ((top >> i) & 1) else 0
        return chk

    check = polymod([ord(c) >> 5 for c in hrp] + [0] + [ord(c) & 31 for c in hrp] + values + [0] * 6) ^ 1
    return hrp + "1" + payload + "".join(BECH32[(check >> 5 * (5 - i)) & 31] for i in range(6))


class LogHost:
    name = "pilot-play-selftest"


def read_from(text):
    def sh(name, script, check=True, timeout=600):
        return subprocess.CompletedProcess(["bash", "-c", script], 0, text, "")
    return sh


def call_log():
    problems = []
    whole = "".join(json.dumps(c) + "\n" for c in DONE)
    cut = whole + json.dumps({"argv": ["compose", "-p", "fbx", "up"], "terms": True})[:3]
    real = play.sh
    try:
        for label, text in (("a log whose last call is still being written", cut), ("a whole log", whole)):
            play.sh = read_from(text)
            try:
                calls = play.calls_of(LogHost())
            except ValueError as e:
                problems.append(f"{label} was not read: {e}")
                continue
            if calls != DONE:
                problems.append(f"{label} read as {calls}, want the {len(DONE)} finished calls {DONE}")
    finally:
        play.sh = real
    return "P.1 a_call_log_read_while_the_stub_writes_gives_only_finished_calls", problems


def recipients():
    problems = []
    tasks = yaml.safe_load((AWS / "ansible" / "pilot-inputs.yml").read_text())
    held = [t for t in tasks if "age-recipients.py" in json.dumps(t)]
    if len(held) != 1:
        problems.append("pilot-inputs.yml has no single task that runs age-recipients.py")
    perms = [t for t in tasks if t.get("name") == "The age recipients file is not group or world writable"]
    if len(perms) != 1:
        problems.append("pilot-inputs.yml does not require the age recipients file not be group or world writable")
    else:
        that = str(perms[0]["ansible.builtin.assert"]["that"])
        if "wgrp" not in that or "woth" not in that:
            problems.append(f"the recipients permission check does not name the group and world write bits: {that}")
    script = AWS / "age-recipients.py"
    good = bech32("age", "q" * 52)
    flipped = good[:-1] + BECH32[(BECH32.index(good[-1]) + 1) % 32]
    cases = (("a valid recipient", f"# the owner\n\n{good}\n", 0), ("one flipped character", flipped + "\n", 1),
             ("a wrong hrp", bech32("btc", "q" * 52) + "\n", 1), ("mixed case", good[0].upper() + good[1:] + "\n", 1),
             ("a bare age1", "age1\n", 1), ("no recipient", "# the owner\n", 1))
    with tempfile.TemporaryDirectory() as tmp:
        for name, text, want in cases:
            path = Path(tmp) / "recipients"
            path.write_text(text)
            r = subprocess.run([sys.executable, "-I", str(script), str(path)], capture_output=True, text=True)
            if (r.returncode == 0) != (want == 0):
                problems.append(f"age-recipients.py with {name} exited {r.returncode}, want {want}: {(r.stdout + r.stderr)[-300:]}")
    return "P.2 the_age_recipients_are_full_age1_lines_comments_and_blanks_ignored_and_the_file_owner_only", problems


def play_options():
    problems = []
    for name in ("pilot-play.sh", "pilot-rollout.sh"):
        text = (AWS / name).read_text()
        for option in ("--start-at-task", "--tags", "--skip-tags"):
            if option in text:
                problems.append(f"{name} passes {option}, which could skip pilot-inputs.yml's first import")
    pilot = (AWS / "ansible" / "pilot.yml").read_text()
    if "pilot-inputs.yml" not in pilot:
        problems.append("pilot.yml does not import pilot-inputs.yml")
    elif pilot.index("pilot-inputs.yml") > pilot.index("pilot-phase.yml"):
        problems.append("pilot.yml imports pilot-inputs.yml after the phase tasks, not first")
    return "P.3 no_wrapper_option_can_skip_the_first_recipients_import", problems


STANZA = "The database backup stanza, so the host archives WAL from the stack's first start"
RESTARTS = "The stack runs at boot, or stays stopped for a recovery (stack_running=false, runbook R3)"


def stanza_after_the_restart():
    problems = []
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]
    tasks = play["tasks"]
    names = [t.get("name") for t in tasks]
    if names.count(STANZA) != 1:
        return "P.4 an_upgrade_gets_the_stanza_after_the_running_container_is_the_new_image", [f"pilot.yml has no single task {STANZA!r}"]
    stanza = names.index(STANZA)
    restarts = names.index(RESTARTS) if RESTARTS in names else None
    if restarts is None:
        problems.append(f"pilot.yml has no task {RESTARTS!r}")
    flush = [i for i, t in enumerate(tasks) if t.get("ansible.builtin.meta") == "flush_handlers"]
    if not flush:
        problems.append("pilot.yml never flushes handlers, so the stanza runs before the pending stack restart, on the release's old postgres image")
    elif flush[-1] != stanza - 1:
        problems.append(f"pilot.yml's flush_handlers is task {flush[-1]}, not the one just before the stanza at {stanza}: the stanza can run before the stack is the new image")
    if any(k > stanza for k in flush):
        problems.append("pilot.yml flushes handlers after the stanza, where it cannot order the restart first")
    return "P.4 an_upgrade_gets_the_stanza_after_the_running_container_is_the_new_image", problems


FAKE_DOCKER = r"""#!/bin/sh
case "$*" in
  *"command -v pgbackrest"*) exit "${HAS:-1}" ;;
  *"pgbackrest stanza-create"*) if [ "${HAS:-1}" = 0 ]; then echo "stanza create ok"; exit 0; fi
    echo "exec: pgbackrest: executable file not found in \$PATH" >&2; exit 126 ;;
esac
exit 0
"""


def stanza_says_why_it_cannot_run():
    problems = []
    script = ROOT / "deploy" / "database-backup.sh"
    with tempfile.TemporaryDirectory() as tmp:
        bin = Path(tmp) / "bin"
        bin.mkdir()
        docker = bin / "docker"
        docker.write_text(FAKE_DOCKER)
        docker.chmod(0o755)
        env = {**os.environ, "PATH": f"{bin}:{os.environ['PATH']}"}
        stock = subprocess.run(["bash", str(script), "stanza"], env={**env, "HAS": "1"}, capture_output=True, text=True)
        said = stock.stdout + stock.stderr
        if stock.returncode == 0:
            problems.append("on a container without pgbackrest the stanza task succeeded, so the play stops only with docker's bare exec error")
        if "has no pgbackrest" not in said:
            problems.append(f"on a container without pgbackrest the stanza task does not say the container has no pgbackrest: {said[-300:]}")
        fresh = subprocess.run(["bash", str(script), "stanza"], env={**env, "HAS": "0"}, capture_output=True, text=True)
        if fresh.returncode != 0 or "stanza create ok" not in fresh.stdout:
            problems.append(f"on a container with pgbackrest the stanza task exited {fresh.returncode} without creating it: {(fresh.stdout + fresh.stderr)[-300:]}")
    return "P.5 the_stanza_task_says_when_the_running_container_has_no_pgbackrest", problems


CIPHER = "The database backup cipher pass, made on the host once"
GUARD = "The backup repository is not given a new cipher pass"


def cipher_pass_guard():
    problems = []
    tasks = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]["tasks"]
    names = [t.get("name") for t in tasks]
    guard = AWS / "pgbackrest-pass-guard.sh"
    if not guard.is_file():
        return "P.6 a_missing_cipher_pass_is_not_replaced_when_the_backup_repository_exists", [f"{guard.relative_to(ROOT)} does not exist"]
    if names.count(CIPHER) != 1:
        return "P.6 a_missing_cipher_pass_is_not_replaced_when_the_backup_repository_exists", [f"pilot.yml has no single task {CIPHER!r}"]
    if GUARD not in names:
        problems.append(f"pilot.yml has no task {GUARD!r} before {CIPHER!r}")
    elif names.index(GUARD) > names.index(CIPHER):
        problems.append(f"pilot.yml runs {GUARD!r} after {CIPHER!r}")
    else:
        task = tasks[names.index(GUARD)]
        cmd = json.dumps(task)
        if "pgbackrest-pass-guard.sh" not in cmd or "database_backup_bucket" not in cmd:
            problems.append(f"the guard task does not run pgbackrest-pass-guard.sh on the backup bucket: {cmd}")
    fake = Path(tempfile.mkdtemp())
    bin = fake / "bin"
    bin.mkdir()
    docker = bin / "docker"
    docker.write_text(r"""#!/bin/sh
printf 'docker %s\n' "$*" >> "$FAKE/log"
case "$*" in
  *"s3api list-objects-v2"*) [ ! -e "$FAKE/fail" ] || exit 254; cat "$FAKE/count" ;;
  *) exit 2 ;;
esac
""")
    docker.chmod(0o755)
    env = {**os.environ, "PATH": f"{bin}:{os.environ['PATH']}", "FAKE": str(fake)}
    present = fake / "pgbackrest.env"
    missing = fake / "absent.env"
    present.write_text("PGBACKREST_REPO1_CIPHER_PASS=x\n")
    cases = (("the file is there", present, "1", False, 0, ""),
             ("the repository is empty", missing, "0", False, 0, ""),
             ("the repository holds a stanza", missing, "1", False, 1, "restore the original database backup cipher pass"),
             ("the bucket cannot be listed", missing, "0", True, 1, "cannot tell whether its backup repository already exists"))
    for label, path, count, fail, want, says in cases:
        (fake / "log").write_text("")
        (fake / "count").write_text(count + "\n")
        if fail:
            (fake / "fail").touch()
        else:
            (fake / "fail").unlink(missing_ok=True)
        r = subprocess.run(["bash", str(guard), str(path), "bucket", "us-west-2", "pgbackrest/"], env=env, capture_output=True, text=True)
        said = r.stdout + r.stderr
        if (r.returncode == 0) != (want == 0) or says not in said:
            problems.append(f"{label}: guard exited {r.returncode}, want {want}, saying {says!r}: {said[-300:]}")
        log = (fake / "log").read_text() if (fake / "log").exists() else ""
        if path == present and "s3api" in log:
            problems.append(f"{label}: the guard listed the bucket though the file is there")
    return "P.6 a_missing_cipher_pass_is_not_replaced_when_the_backup_repository_exists", problems


def hosts_carry_the_checkout_label():
    problems = []
    calls = []

    def record(*args, check=True, timeout=600, stdin=None):
        calls.append(args)
        return subprocess.CompletedProcess(["docker", *args], 0, "running\n", "")
    real = play.docker
    play.docker = record
    try:
        play.Host("fbx-test-label-selftest", "debian:13", "plain", docker_up=False)
        play.SystemdHost("fbx-test-label-selftest", "debian:13", "systemd")
    finally:
        play.docker = real
    want = ["--label", f"fbx.test-host.root={ROOT}"]
    runs = [list(c) for c in calls if c[0] == "run"]
    if len(runs) != 2:
        problems.append(f"the two test hosts made {len(runs)} docker run calls, not 2")
    for argv in runs:
        if not any(argv[i:i + 2] == want for i in range(len(argv))):
            problems.append(f"a test host was started without {' '.join(want)}: docker {' '.join(argv)}")
    return "hosts_carry_the_checkout_label", problems


def terms_mount_normalised():
    problems = []
    if not hasattr(play, "bind_mount"):
        return "P.8 the_terms_mount_compares_without_the_omitted_create_host_path_false", [
            "pilot_play has no bind_mount normaliser, so a Compose that omits create_host_path false reads as a different mount"]
    want = [{"type": "bind", "source": "/x/launch-terms.json", "target": "/run/fbx-launch/terms.json", "read_only": True, "bind": {"create_host_path": False}}]
    same = [{"type": "bind", "source": "/x/launch-terms.json", "target": "/run/fbx-launch/terms.json", "read_only": True, "bind": {}}]
    creates = [{"type": "bind", "source": "/x/launch-terms.json", "target": "/run/fbx-launch/terms.json", "read_only": True, "bind": {"create_host_path": True}}]
    if [play.bind_mount(m) for m in same] != [play.bind_mount(m) for m in want]:
        problems.append(f"an omitted create_host_path false normalised to {[play.bind_mount(m) for m in same]}, not {[play.bind_mount(m) for m in want]}")
    if [play.bind_mount(m) for m in creates] == [play.bind_mount(m) for m in want]:
        problems.append("a mount that creates the missing host path was accepted as the pinned one")
    return "P.8 the_terms_mount_compares_without_the_omitted_create_host_path_false", problems


def reloads_only_changed_containers():
    problems = []
    for name in ("fbx-pilot.service", "fbx-try.service"):
        text = (AWS / name).read_text()
        reloads = [ln for ln in text.splitlines() if ln.startswith("ExecReload=")]
        starts = [ln for ln in text.splitlines() if ln.startswith("ExecStart=")]
        if len(reloads) != 1 or len(starts) != 1:
            problems.append(f"{name} has {len(reloads)} ExecReload lines and {len(starts)} ExecStart lines, not one each")
        elif reloads[0] != "ExecReload=" + starts[0][len("ExecStart="):]:
            problems.append(f"{name}'s ExecReload is not its ExecStart's compose up -d: {reloads[0]}")
        elif " down" in reloads[0]:
            problems.append(f"{name}'s ExecReload stops the stack")
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]
    handlers = {h["name"]: h for h in play["handlers"]}
    stack = handlers.get("Restart the stack", {})
    if stack.get("ansible.builtin.systemd_service") != {"name": "fbx-pilot", "state": "reloaded", "daemon_reload": True}:
        problems.append(f"pilot.yml's Restart the stack handler is {stack!r}, not a systemd reload of fbx-pilot with daemon_reload")
    for handler, container in (("Restart the front", "fbx-front-1"), ("Restart Kratos", "fbx-kratos-1")):
        got = handlers.get(handler, {})
        command = got.get("ansible.builtin.command")
        argv = command.get("argv") if isinstance(command, dict) else None
        if argv != ["/opt/fbx/deploy/restart-unless-started.sh", container, "{{ ansible_facts.date_time.epoch }}"]:
            problems.append(f"pilot.yml's {handler!r} handler is {got!r}, not restart-unless-started.sh for {container} with the play's start time: a container the stack reload already started must not start again")
    order = [h["name"] for h in play["handlers"]]
    if "Restart the stack" not in order or any(order.index(h) < order.index("Restart the stack") for h in ("Restart the front", "Restart Kratos") if h in order):
        problems.append(f"pilot.yml runs its handlers in the order {order}; the stack's reload must come before the front's and Kratos's restarts, so those can see what the reload started")
    placed = [t for t in play["tasks"] if (t.get("ansible.builtin.copy") or {}).get("dest") == "/opt/fbx/deploy/restart-unless-started.sh"]
    if len(placed) != 1 or placed[0]["ansible.builtin.copy"].get("src") != "{{ aws }}/restart-unless-started.sh" or placed[0]["ansible.builtin.copy"].get("mode") != "0755":
        problems.append(f"pilot.yml does not place restart-unless-started.sh once, mode 0755, from the aws directory: {placed!r}")
    tasks = {t["name"]: t for t in play["tasks"]}
    for task, handler in (("The pilot's site file", "Restart the front"), ("Kratos's identity schema and mail templates", "Restart Kratos"),
                          ("Kratos's pilot configuration", "Restart Kratos")):
        found = tasks.get(task, {}).get("notify")
        if found != handler:
            problems.append(f"pilot.yml's {task!r} notifies {found!r}, not {handler!r}")
    phase = yaml.safe_load((AWS / "ansible" / "pilot-phase.yml").read_text())
    smtp = [t for t in phase if t.get("name") == "Kratos's SMTP file"]
    if len(smtp) != 1 or smtp[0].get("notify") != "Restart Kratos":
        problems.append("pilot-phase.yml's Kratos's SMTP file does not notify Restart Kratos")
    unit = yaml.safe_load((AWS / "ansible" / "pilot-unit.yml").read_text())
    overlay = [t for t in unit if t.get("name") == "The custody overlay in the stack's unit"]
    if len(overlay) != 1 or "ExecReload=" not in overlay[0].get("ansible.builtin.copy", {}).get("content", "") \
            or " up -d --no-build --remove-orphans" not in overlay[0].get("ansible.builtin.copy", {}).get("content", ""):
        problems.append("pilot-unit.yml's custody drop-in has no ExecReload running the compose up")
    custody = yaml.safe_load((AWS / "ansible" / "pilot-custody-overlay.yml").read_text())
    handlers2 = {h["name"]: h for h in custody[0]["handlers"]}
    if handlers2.get("Restart the stack", {}).get("ansible.builtin.systemd_service", {}).get("state") != "reloaded":
        problems.append("pilot-custody-overlay.yml's Restart the stack handler does not reload fbx-pilot")
    dropins = [t for t in custody[0]["tasks"] if t.get("name") == "The custody overlay in the stack's unit"]
    if len(dropins) != 1 or "ExecReload=" not in dropins[0].get("ansible.builtin.copy", {}).get("content", ""):
        problems.append("pilot-custody-overlay.yml's custody drop-in has no ExecReload")
    classes = json.loads((AWS / "rollout" / "tasks.json").read_text())["tasks"]
    for handler in ("Restart the front", "Restart Kratos"):
        if classes.get(handler, {}).get("class") != "host":
            problems.append(f"rollout/tasks.json does not class {handler!r} host")
    return "P.9 a_release_reloads_the_stack_and_restarts_only_the_front_or_kratos_when_their_mounted_files_change", problems


def harness_stubs_every_notified_handler():
    problems = []
    captured = {}
    real = play.run_play

    def run_play(name, playbook, phase, more, drop=()):
        captured["playbook"] = playbook
        return 0, ""

    try:
        play.run_play = run_play
        play.Host.play(LogHost(), "certification")
    finally:
        play.run_play = real
    if "playbook" not in captured:
        problems.append("pilot_play.py's Host.play did not run the play")
    else:
        book = yaml.safe_load(captured["playbook"])[0]
        handlers = {h["name"] for h in book.get("handlers") or []}
        notified = sorted({n for t in book["tasks"] for n in ([t["notify"]] if isinstance(t.get("notify"), str) else t.get("notify") or [])})
        missing = [n for n in notified if n not in handlers]
        if missing:
            problems.append(f"the play's harness tasks notify {missing} but its handlers are {sorted(handlers)}; Ansible would fail with 'The requested handler ... was not found'")
    return "P.10 the_pilot_play_harness_stubs_every_handler_its_tasks_notify", problems


def restart_unless_started():
    problems = []
    script = AWS / "restart-unless-started.sh"
    if not script.is_file():
        return "P.11 a_container_the_stack_reload_started_is_not_restarted_again_in_the_same_play", [f"{script} does not exist"]
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "bin").mkdir()
        stub = tmp / "bin" / "docker"
        stub.write_text('#!/bin/sh\necho "$*" >> "$FAKE/calls"\ncase "$1" in\n  inspect) [ -f "$FAKE/missing" ] && exit 1; cat "$FAKE/started" ;;\n  restart) echo "$2" ;;\nesac\n')
        stub.chmod(0o755)
        since = 1798552800
        cases = (("a container that started before the play", "2026-12-29T13:00:00.123456789Z", "restarted fbx-front-1", True),
                 ("a container the stack reload started after the play began", "2026-12-29T14:00:30.987654321Z", "kept fbx-front-1", False),
                 ("a container that started in the play's first second", "2026-12-29T14:00:00.000000000Z", "kept fbx-front-1", False))
        for name, started, said, restarts in cases:
            (tmp / "started").write_text(started + "\n")
            (tmp / "calls").write_text("")
            run = subprocess.run(["/bin/sh", str(script), "fbx-front-1", str(since)], capture_output=True, text=True,
                                 env={"PATH": f"{tmp / 'bin'}:/usr/bin:/bin", "FAKE": str(tmp)})
            calls = (tmp / "calls").read_text().splitlines()
            did = "restart fbx-front-1" in calls
            if run.returncode != 0 or not run.stdout.startswith(said) or did != restarts:
                problems.append(f"{name}: exit {run.returncode}, said {run.stdout!r}, calls {calls}; want {said!r} and restart {restarts}")
        (tmp / "missing").write_text("")
        run = subprocess.run(["/bin/sh", str(script), "fbx-front-1", str(since)], capture_output=True, text=True,
                             env={"PATH": f"{tmp / 'bin'}:/usr/bin:/bin", "FAKE": str(tmp)})
        if run.returncode == 0 or "restart fbx-front-1" in (tmp / "calls").read_text().splitlines():
            problems.append(f"a container Docker cannot find should fail the handler, not pass: exit {run.returncode}")
        run = subprocess.run(["/bin/sh", str(script), "fbx-front-1"], capture_output=True, text=True, env={"PATH": f"{tmp / 'bin'}:/usr/bin:/bin", "FAKE": str(tmp)})
        if run.returncode == 0:
            problems.append("a call without the play's start time should fail")
    return "P.11 a_container_the_stack_reload_started_is_not_restarted_again_in_the_same_play", problems


def main():
    results = [call_log(), recipients(), play_options(), stanza_after_the_restart(), stanza_says_why_it_cannot_run(), cipher_pass_guard(), hosts_carry_the_checkout_label(), terms_mount_normalised(), reloads_only_changed_containers(), harness_stubs_every_notified_handler(), restart_unless_started()]
    failed = [name for name, problems in results if problems]
    for name, problems in results:
        if problems:
            print(f"FAIL {name}: " + "; ".join(problems), file=sys.stderr)
    if failed:
        sys.exit(1)
    print(f"PASS P.1 a_call_log_read_while_the_stub_writes_gives_only_finished_calls: a docker.calls whose last line has no newline yet reads as the calls before it, and a whole log reads every call")
    print("PASS P.2 the_age_recipients_are_full_age1_lines_comments_and_blanks_ignored_and_the_file_owner_only: age-recipients.py verifies each recipient's Bech32 checksum, age prefix and lower case, ignores comments and blanks, and the file is not group or world writable")
    print("PASS P.3 no_wrapper_option_can_skip_the_first_recipients_import: pilot-play.sh and pilot-rollout.sh pass no --start-at-task, --tags or --skip-tags")
    print("PASS P.4 an_upgrade_gets_the_stanza_after_the_running_container_is_the_new_image: pilot.yml flushes the stack restart just before the stanza task, so the old stock container cannot answer it")
    print("PASS P.5 the_stanza_task_says_when_the_running_container_has_no_pgbackrest: database-backup.sh refuses a stock container with its own message and creates the stanza once pgbackrest is there")
    print("PASS P.6 a_missing_cipher_pass_is_not_replaced_when_the_backup_repository_exists: pilot.yml refuses to make a new pgbackrest.env when the backup bucket already holds the repository, and only makes one when the bucket is empty")
    print(f"PASS P.7 a_test_host_carries_its_checkout_root_so_a_cancelled_job_s_clean_up_removes_it: both kinds of test host are started with --label fbx.test-host.root={ROOT}, the label check/ci_cleanup.sh removes for its own checkout")
    print("PASS P.8 the_terms_mount_compares_without_the_omitted_create_host_path_false: a Compose config omitting create_host_path false matches the pinned terms mount, and one that creates the host path is refused")
    print("PASS P.9 a_release_reloads_the_stack_and_restarts_only_the_front_or_kratos_when_their_mounted_files_change: the stack unit's ExecReload runs the same compose up -d as ExecStart with no down, the play reloads fbx-pilot, and only the front and Kratos restart for their mounted files")
    print("PASS P.10 the_pilot_play_harness_stubs_every_handler_its_tasks_notify: pilot_play.py's harness gives a stub for every handler the play's tasks notify, so Ansible never refuses a missing handler")
    print("PASS P.11 a_container_the_stack_reload_started_is_not_restarted_again_in_the_same_play: restart-unless-started.sh restarts a container that began before the play and keeps one the reload already started")


if __name__ == "__main__":
    main()
