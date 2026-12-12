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


def main():
    results = [call_log(), recipients(), play_options(), stanza_after_the_restart(), stanza_says_why_it_cannot_run()]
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


if __name__ == "__main__":
    main()
