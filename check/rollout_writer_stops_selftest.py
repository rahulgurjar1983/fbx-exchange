import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
COMPARE = ROOT / "deploy/aws/rollout/compare.py"
BUDGET = ROOT / "crates/fbx-budget/src/lib.rs"
FACTS_SH = ROOT / "deploy/aws/rollout/host/facts.sh"
ROLLOUT_SH = ROOT / "deploy/aws/pilot-rollout.sh"
OLD = "c" * 64
NEW = "d" * 64
T0 = "2027-01-01T19:05:00.000000000Z"
T1 = "2027-01-01T19:09:30.000000000Z"
T2 = "2027-01-01T19:15:10.000000000Z"
EARLY = "2026-12-30T03:00:00.000000000Z"
STOP_A = "2027-01-01T19:07:23.120000000Z"
STOP_B = "2027-01-01T19:08:27.450000000Z"
STOP_C = "2027-01-01T19:15:02.000000000Z"


def require(ok, message):
    if not ok:
        raise SystemExit(f"FAIL: {message}")


def facts(container, observed, restarts, stops=()):
    lines = [f"FACT exchange_id {container}", f"FACT exchange_observed {observed}", f"FACT exchange_restarts {restarts}"]
    lines += [f"FACT writer_stop {stamp}" for stamp in stops]
    return "\n".join(lines) + "\n"


def judge(before, after, preplay=None, strip=()):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for phase in ("before", "after"):
            (root / phase).mkdir()
            for name in ("record", "settings", "pgstate", "sessions", "chain", "facts"):
                (root / phase / f"{name}.txt").write_text("")
        (root / "before/facts.txt").write_text(before)
        (root / "after/facts.txt").write_text(after)
        if preplay is not None:
            (root / "before/facts-preplay.txt").write_text(preplay)
        spec = root / "input.json"
        head = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True, cwd=ROOT, check=True).stdout.strip()
        spec.write_text(json.dumps({"from": head, "expected_changed_tasks": [], "expected_changed_files": [], "expected_migrations": {"journal": [], "identity": []}, "expected_new_settings": []}))
        result = subprocess.run([sys.executable, "-I", str(COMPARE), str(root), str(spec), str(BUDGET)],
                                capture_output=True, text=True, cwd=ROOT)
    lines = [line for line in result.stdout.splitlines() if line.split(" ", 2)[1:2] == ["writer-stops:"] or line == "PASS writer-stops"]
    require(len(lines) == 1, f"the comparison gave no single writer-stops line: {result.stdout[-600:]} {result.stderr[-300:]}")
    return result.returncode, lines[0]


def planned_replacement_is_not_a_writer_stop():
    code, line = judge(facts(OLD, T0, 0), facts(NEW, T2, 0), facts(OLD, T1, 0))
    require(line == "PASS writer-stops", f"a planned replacement with no stop was named a writer stop: {line}")
    code, line = judge(facts(OLD, T0, 3), facts(NEW, T2, 0), facts(OLD, T1, 3))
    require(line == "PASS writer-stops", f"a new container id with a lower restart count was named a writer stop: {line}")
    print("PASS: planned_replacement_is_not_a_writer_stop")


def stops_before_the_rollout_are_not_counted():
    code, line = judge(facts(OLD, T0, 1, [EARLY]), facts(OLD, T2, 1, [EARLY]))
    require(line == "PASS writer-stops", f"a stop a day before the rollout was counted: {line}")
    print("PASS: stops_before_the_rollout_are_not_counted")


def a_crash_restart_of_the_old_container_before_the_replacement_is_found():
    code, line = judge(facts(OLD, T0, 0), facts(NEW, T2, 0), facts(OLD, T1, 2, [STOP_A, STOP_B]))
    require(line == f"FAIL writer-stops: 2 during the rollout at {STOP_A}, {STOP_B}", f"two crash restarts before the replacement: {line}")
    require(code != 0, "a writer stop did not fail the comparison")
    print("PASS: a_crash_restart_of_the_old_container_before_the_replacement_is_found")


def a_crash_restart_of_the_new_container_is_found():
    code, line = judge(facts(OLD, T0, 0), facts(NEW, T2, 1, [STOP_C]), facts(OLD, T1, 0))
    require(line == f"FAIL writer-stops: 1 during the rollout at {STOP_C}", f"one crash restart after the replacement: {line}")
    print("PASS: a_crash_restart_of_the_new_container_is_found")


def a_crash_restart_with_no_replacement_is_found_by_count_and_by_log():
    code, line = judge(facts(OLD, T0, 0), facts(OLD, T2, 1, [STOP_A]))
    require(line == f"FAIL writer-stops: 1 during the rollout at {STOP_A}", f"one crash restart, same container: {line}")
    code, line = judge(facts(OLD, T0, 0), facts(OLD, T2, 2))
    require(line.startswith("FAIL writer-stops: 2 during the rollout at ") and "unknown" in line, f"a restart count with no log line: {line}")
    print("PASS: a_crash_restart_with_no_replacement_is_found_by_count_and_by_log")


def an_unreadable_reading_fails_the_finding():
    code, line = judge("FACT exchange_restarts 0\n", facts(NEW, T2, 0))
    require(line.startswith("FAIL writer-stops:") and "unreadable" in line, f"a before-record with no container id passed: {line}")
    print("PASS: an_unreadable_reading_fails_the_finding")


def the_host_reads_the_container_id_the_count_and_the_log_lines():
    text = FACTS_SH.read_text()
    for needle in ("FACT exchange_id", "FACT exchange_observed", "FACT writer_stop", "docker logs --timestamps"):
        require(needle in text, f"facts.sh does not give {needle}")
    require("the writer stopped: " in text, "facts.sh does not match the writer-stopped log line")
    print("PASS: the_host_reads_the_container_id_the_count_and_the_log_lines")


def the_rollout_reads_the_host_again_just_before_the_play():
    text = ROLLOUT_SH.read_text()
    c2 = re.search(r"^c2\(\) \{\n(.*?)^\}\n", text, re.M | re.S)
    require(c2 and "facts-preplay.txt" in c2[1], "C2 does not record the host's facts before the play")
    print("PASS: the_rollout_reads_the_host_again_just_before_the_play")


def main():
    planned_replacement_is_not_a_writer_stop()
    stops_before_the_rollout_are_not_counted()
    a_crash_restart_of_the_old_container_before_the_replacement_is_found()
    a_crash_restart_of_the_new_container_is_found()
    a_crash_restart_with_no_replacement_is_found_by_count_and_by_log()
    an_unreadable_reading_fails_the_finding()
    the_host_reads_the_container_id_the_count_and_the_log_lines()
    the_rollout_reads_the_host_again_just_before_the_play()


if __name__ == "__main__":
    main()
