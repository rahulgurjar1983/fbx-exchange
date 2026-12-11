import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_play as play

DONE = [{"argv": ["ps", "-aq"], "terms": False, "key": False, "unit_new": True},
        {"argv": ["compose", "-p", "fbx", "up", "-d"], "terms": True, "key": True, "unit_new": True}]


class LogHost:
    name = "pilot-play-selftest"


def read_from(text):
    def sh(name, script, check=True, timeout=600):
        return subprocess.CompletedProcess(["bash", "-c", script], 0, text, "")
    return sh


def main():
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
    if problems:
        print("FAIL P.1 a_call_log_read_while_the_stub_writes_gives_only_finished_calls: " + "; ".join(problems), file=sys.stderr)
        sys.exit(1)
    print("PASS P.1 a_call_log_read_while_the_stub_writes_gives_only_finished_calls: a docker.calls whose last line has no newline yet reads as the calls before it, and a whole log reads every call")


if __name__ == "__main__":
    main()
