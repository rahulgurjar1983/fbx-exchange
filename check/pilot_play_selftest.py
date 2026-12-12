import json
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


def main():
    results = [call_log(), recipients(), play_options()]
    failed = [name for name, problems in results if problems]
    for name, problems in results:
        if problems:
            print(f"FAIL {name}: " + "; ".join(problems), file=sys.stderr)
    if failed:
        sys.exit(1)
    print(f"PASS P.1 a_call_log_read_while_the_stub_writes_gives_only_finished_calls: a docker.calls whose last line has no newline yet reads as the calls before it, and a whole log reads every call")
    print("PASS P.2 the_age_recipients_are_full_age1_lines_comments_and_blanks_ignored_and_the_file_owner_only: age-recipients.py verifies each recipient's Bech32 checksum, age prefix and lower case, ignores comments and blanks, and the file is not group or world writable")
    print("PASS P.3 no_wrapper_option_can_skip_the_first_recipients_import: pilot-play.sh and pilot-rollout.sh pass no --start-at-task, --tags or --skip-tags")


if __name__ == "__main__":
    main()
