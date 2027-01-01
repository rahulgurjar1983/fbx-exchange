import os
import re
import stat
import subprocess
import tempfile
import threading
import time
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
ROLLOUT = ROOT / "deploy/aws/rollout"
HEAVY = ROLLOUT / "heavy.sh"
HOST = ROLLOUT / "host"
BUDGET = ROOT / "crates/fbx-budget/src/lib.rs"
ROLLOUT_SH = ROOT / "deploy/aws/pilot-rollout.sh"
RUNBOOK = ROOT / "docs/pilot-runbook.md"
DIGEST = "a" * 64
REF = f"registry.example/fbx-exchange@sha256:{DIGEST}"
REF2 = f"registry.example/fbx-front@sha256:{'b' * 64}"
QUIET = "some avg10=1.50 avg60=0.80 avg300=0.40 total=10\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n"
BUSY = "some avg10=35.20 avg60=20.00 avg300=10.00 total=99\nfull avg10=30.00 avg60=15.00 avg300=5.00 total=90\n"

NICE = r"""#!/usr/bin/env bash
adjust=""
if [ "${1:-}" = -n ]; then adjust="${2:-}"; shift 2 2>/dev/null || { echo "nice: option requires an argument -- 'n'" >&2; exit 125; }
elif [[ "${1:-}" == --adjustment=* ]]; then adjust="${1#--adjustment=}"; shift
else echo "nice: stand-in accepts -n <adjustment> or --adjustment=<adjustment> only" >&2; exit 125; fi
[[ "$adjust" =~ ^-?[0-9]+$ ]] && [ "$adjust" -ge -20 ] && [ "$adjust" -le 19 ] || { echo "nice: invalid adjustment '$adjust'" >&2; exit 125; }
[ "$#" -gt 0 ] || { echo "nice: a command is required" >&2; exit 125; }
printf 'nice %s %s\n' "$adjust" "$*" >> "$FAKE/invocations"
exec "$@"
"""
IONICE = r"""#!/usr/bin/env bash
class=""; level=""; pid=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -c) class="${2:-}"; shift 2 2>/dev/null || { echo "ionice: option requires an argument -- 'c'" >&2; exit 1; } ;;
    -n) level="${2:-}"; shift 2 2>/dev/null || { echo "ionice: option requires an argument -- 'n'" >&2; exit 1; } ;;
    -p) pid="${2:-}"; shift 2 2>/dev/null || { echo "ionice: option requires an argument -- 'p'" >&2; exit 1; } ;;
    --) shift; break ;;
    -*) echo "ionice: invalid option $1" >&2; exit 1 ;;
    *) break ;;
  esac
done
[[ "$class" =~ ^[0-3]$|^(none|realtime|best-effort|idle)$ ]] || { echo "ionice: bad class '$class'" >&2; exit 1; }
[ -z "$level" ] || [[ "$level" =~ ^[0-7]$ ]] || { echo "ionice: bad class data '$level'" >&2; exit 1; }
if [ -n "$pid" ]; then
  [[ "$pid" =~ ^[0-9]+$ ]] || { echo "ionice: bad pid '$pid'" >&2; exit 1; }
  printf 'ionice-p %s %s\n' "$class" "$pid" >> "$FAKE/invocations"
  exit 0
fi
[ "$#" -gt 0 ] || { echo "ionice: a command is required" >&2; exit 1; }
printf 'ionice %s %s\n' "$class" "$*" >> "$FAKE/invocations"
exec "$@"
"""
RENICE = r"""#!/usr/bin/env bash
[ "${1:-}" = -n ] && [[ "${2:-}" =~ ^-?[0-9]+$ ]] && [ "${3:-}" = -p ] && [[ "${4:-}" =~ ^[0-9]+$ ]] && [ "$#" = 4 ] \
  || { echo "renice: stand-in accepts -n <priority> -p <pid> only" >&2; exit 1; }
printf 'renice %s %s\n' "$2" "$4" >> "$FAKE/invocations"
"""
DOCKER = r"""#!/usr/bin/env bash
printf '%s docker %s\n' "$(date +%s.%N)" "$*" >> "$FAKE/docker"
case "${1:-}" in
  pull)
    [ "${2:-}" = -q ] && [ "$#" = 3 ] || { echo "docker pull: stand-in takes -q <reference>" >&2; exit 1; }
    printf '%s start %s\n' "$(date +%s.%N)" "$3" >> "$FAKE/pulls"
    [ -z "${FAKE_PULL_SLEEP:-}" ] || sleep "$FAKE_PULL_SLEEP"
    [ -z "${FAKE_PULL_BUSY:-}" ] || cp "$FAKE_PULL_BUSY" "$FBX_ROLLOUT_IO_PRESSURE"
    printf '%s end %s\n' "$(date +%s.%N)" "$3" >> "$FAKE/pulls"
    ;;
  images) printf '%s\n' "$FAKE_HAVE" ;;
  *) echo "docker: stand-in does not know $*" >&2; exit 1 ;;
esac
"""


def require(ok, message):
    if not ok:
        raise SystemExit(f"FAIL: {message}")


class World:
    def __init__(self, directory):
        self.dir = Path(directory)
        self.bin = self.dir / "bin"
        self.bin.mkdir()
        for name, body in (("nice", NICE), ("ionice", IONICE), ("renice", RENICE), ("docker", DOCKER)):
            path = self.bin / name
            path.write_text(body)
            path.chmod(path.stat().st_mode | stat.S_IEXEC)
        self.pressure = self.dir / "io"
        self.pressure.write_text(QUIET)
        self.busy = self.dir / "io-busy"
        self.busy.write_text(BUSY)
        (self.dir / "invocations").touch()
        (self.dir / "docker").touch()
        (self.dir / "pulls").touch()

    def env(self, wait_ms=2000, poll_ms=20, **extra):
        return {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "FAKE": str(self.dir),
            "FAKE_HAVE": f"registry.example/x@sha256:{DIGEST}\nregistry.example/y@sha256:{'b' * 64}",
            "FBX_ROLLOUT_IO_PRESSURE": str(self.pressure),
            "FBX_ROLLOUT_HEAVY_LOCK": str(self.dir / "heavy.lock"),
            "FBX_ROLLOUT_IO_AVG10_MAX": "10",
            "FBX_ROLLOUT_IO_WAIT_MS": str(wait_ms),
            "FBX_ROLLOUT_IO_POLL_MS": str(poll_ms),
            "FBX_BACKUP_DIR": str(self.dir / "backups"),
            "FBX_HOST_ENV": str(self.dir / "host.env"),
            **extra,
        }

    def start(self, script, *args, **kwargs):
        body = HEAVY.read_text() + "\n" + (HOST / f"{script}.sh").read_text()
        return subprocess.Popen(["bash", "-s", "--", *map(str, args)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, text=True, env=self.env(**kwargs)), body

    def run(self, script, *args, timeout=30, **kwargs):
        proc, body = self.start(script, *args, **kwargs)
        out, err = proc.communicate(body, timeout=timeout)
        return proc.returncode, out, err

    def lines(self, name):
        return [line for line in (self.dir / name).read_text().splitlines() if line]


def with_world(test):
    def wrapped():
        with tempfile.TemporaryDirectory() as directory:
            test(World(directory))
        print(f"PASS: {test.__name__}")
    return wrapped


@with_world
def heavy_commands_run_at_idle_priority_through_the_helper(world):
    code, out, err = world.run("prepull", REF)
    require(code == 0 and out.rstrip().endswith("DONE"), f"prepull failed on a quiet host: {code} {out} {err}")
    seen = world.lines("invocations")
    require(any(re.fullmatch(r"renice 19 \d+", line) for line in seen), f"the script did not lower its own CPU priority: {seen}")
    require(any(re.fullmatch(r"ionice-p 3 \d+", line) for line in seen), f"the script did not lower its own IO class: {seen}")
    want = f"nice 19 ionice -c 3 docker pull -q {REF}"
    require(want in seen, f"docker pull did not run as '{want}': {seen}")
    require(seen.index(want) > min(i for i, line in enumerate(seen) if line.startswith("renice")),
            "the command ran before the script lowered its priority")
    require(len(world.lines("pulls")) == 2, f"want one pull: {world.lines('pulls')}")


@with_world
def the_guard_waits_above_the_bound_and_goes_on_below_it(world):
    world.pressure.write_text(BUSY)
    released = {}

    def calm():
        time.sleep(0.4)
        released["at"] = time.time()
        world.pressure.write_text(QUIET)

    thread = threading.Thread(target=calm)
    thread.start()
    started = time.time()
    code, out, err = world.run("prepull", REF, wait_ms=10000, poll_ms=50)
    thread.join()
    require(code == 0, f"prepull did not finish after the pressure fell: {code} {out} {err}")
    pulls = world.lines("pulls")
    begun = float(pulls[0].split()[0])
    require(begun >= released["at"] - 0.01, f"the pull began at {begun - started:.2f} s, before the pressure fell at {released['at'] - started:.2f} s")
    require("IO-GUARD waiting: prepull" in err and "IO-GUARD running: prepull" in err, f"the wait and the resume are not named: {err}")


@with_world
def the_guard_stops_at_the_cap_before_the_step_with_a_named_line(world):
    world.pressure.write_text(BUSY)
    began = time.time()
    code, out, err = world.run("prepull", REF, wait_ms=400, poll_ms=50)
    took = time.time() - began
    require(code == 75, f"want exit 75 at the cap, got {code}: {out} {err}")
    require("DONE" not in out, "a stopped step said DONE")
    require(re.search(r"STOP io-pressure: prepull not started: IO pressure some avg10=35\.2 stayed above 10", err), f"no named stop line: {err}")
    require(not world.lines("pulls") and not world.lines("docker"), "a command ran after the guard stopped the step")
    require(0.35 <= took < 5, f"the wait ran {took:.2f} s, want about the 0.4 s cap")


@with_world
def the_cap_is_total_across_steps_and_the_guard_runs_between_steps(world):
    code, out, err = world.run("prepull", REF, REF2, wait_ms=300, poll_ms=50, FAKE_PULL_BUSY=str(world.busy))
    require(code == 75, f"want exit 75 between two pulls, got {code}: {out} {err}")
    pulls = [line.split()[1:] for line in world.lines("pulls")]
    require(pulls == [["start", REF], ["end", REF]], f"only the first pull may have run: {pulls}")
    require("STOP io-pressure: prepull" in err, f"no named stop line between steps: {err}")


@with_world
def heavy_steps_never_run_at_the_same_time(world):
    first, body = world.start("prepull", REF, FAKE_PULL_SLEEP="0.5")
    time.sleep(0.15)
    second, body2 = world.start("prepull", REF2, FAKE_PULL_SLEEP="0.2", wait_ms=10000)
    first.communicate(body, timeout=30)
    second.communicate(body2, timeout=30)
    require(first.returncode == 0 and second.returncode == 0, f"a serialized step failed: {first.returncode} {second.returncode}")
    spans = {}
    for line in world.lines("pulls"):
        stamp, kind, ref = line.split()
        spans.setdefault(ref, {})[kind] = float(stamp)
    a, b = spans[REF], spans[REF2]
    require(a["end"] <= b["start"] or b["end"] <= a["start"], f"two heavy steps overlapped: {spans}")


@with_world
def an_unreadable_pressure_file_stops_the_step(world):
    world.pressure.write_text("nothing here\n")
    code, out, err = world.run("prepull", REF)
    require(code == 75 and "STOP io-pressure: prepull not started" in err and not world.lines("pulls"), f"an unreadable pressure reading let the step run: {code} {err}")


@with_world
def steps_after_the_exchange_is_replaced_skip_at_the_cap_and_finish(world):
    world.pressure.write_text(BUSY)
    code, out, err = world.run("prune", wait_ms=200, poll_ms=50)
    require(code == 0 and out.rstrip().endswith("DONE"), f"prune must finish cleanly at the cap: {code} {out} {err}")
    require("PRUNE skipped: IO pressure some avg10=35.2" in out, f"no skip line: {out}")
    require("IO-GUARD skipped: prune" in err, f"no named guard line: {err}")
    require(not world.lines("docker"), "prune touched docker under pressure")
    for name, days in (("fbx-old1", 40), ("fbx-old2", 30)):
        folder = world.dir / "backups" / name
        folder.mkdir(parents=True)
        (folder / "file").write_text("x")
        old = time.time() - days * 86400
        os.utime(folder / "file", (old, old))
        os.utime(folder, (old, old))
    backups = world.dir / "backups" / "fbx-old1"
    (world.dir / "host.env").write_text("FBX_DATABASE_BACKUP_BUCKET=bucket\nFBX_DATABASE_BACKUP_REGION=us-west-2\n")
    code, out, err = world.run("archive", "archive-test", 2, 0, 1, 1, 1048576, 600, wait_ms=200, poll_ms=50)
    require(code == 0 and out.rstrip().endswith("DONE"), f"archive must finish cleanly at the cap: {code} {out} {err}")
    require("ARCHIVE skipped: IO pressure" in out and backups.is_dir(), f"archive did not skip and keep the directory: {out}")
    require(not world.lines("docker"), "archive ran docker under pressure")


def guarded_scripts_match_the_point_of_no_return():
    before_play = {"backup": "stop", "prepull": "stop", "full_replay": "stop"}
    after_play = {"prune": "skip", "archive": "skip"}
    for name, mode in {**before_play, **after_play}.items():
        body = (HOST / f"{name}.sh").read_text()
        modes = set(re.findall(r"\bheavy(?:_start|_between)?\s+[\w-]+\s+(stop|skip)\b", body))
        modes |= set(re.findall(r"\bheavy_(?:start|between)\s+\S+\s+(stop|skip)\b", body))
        require(modes == {mode}, f"{name}.sh guards with {sorted(modes)}, want only {mode}")
    rollout = ROLLOUT_SH.read_text()
    tidy = re.search(r"^tidy_host\(\) \{\n(.*?)^\}\n", rollout, re.M | re.S)
    require(tidy and "host_script prune" in tidy[1] and "host_script archive" in tidy[1], "prune and archive no longer run from tidy_host")
    for name in after_play:
        require(len(re.findall(rf"host_script {name}\b", rollout)) == 1, f"{name} runs from more than one place")
    require("tidy_host" in re.search(r"^u10\(\) \{\n(.*?)^\}\n", rollout, re.M | re.S)[1], "tidy_host is not part of U10")
    order = re.search(r"for s in (U1 U2 U3 W1 U4 U6 C2 W8 .*?); do", rollout)
    require(order, "the all step order is not found")
    steps = order[1].split()
    require(steps.index("U3") < steps.index("W8") and steps.index("U4") < steps.index("W8"), "a stop-mode step runs after W8")
    require(steps.index("W8") < steps.index("U10"), "prune and archive run before the play")
    print("PASS: guarded_scripts_match_the_point_of_no_return")


HEAVY_TOOL = re.compile(r"\b(?:pg_dump|pg_restore|docker pull|docker rmi|docker run|tar -C|gzip -n)\b")
WRAPPED = re.compile(r"\bheavy\b|\bheavy_idle\b|\bbounded\b|nice -n 19 ionice -c 3")


def every_heavy_command_is_wrapped():
    for name in ("backup", "prepull", "prune", "archive", "full_replay"):
        lines = (HOST / f"{name}.sh").read_text().replace("\\\n", " ").splitlines()
        require(any(re.match(r"\s*heavy_start\s", line) for line in lines), f"{name}.sh never takes the heavy-step lock")
        for number, line in enumerate(lines, 1):
            if HEAVY_TOOL.search(line) and not WRAPPED.search(line) and "command -v" not in line and "grep" not in line and "pg_restore -l" not in line and not line.lstrip().startswith("echo") and "lacks" not in line:
                raise SystemExit(f"FAIL: {name}.sh:{number} runs a heavy command outside the helper: {line.strip()}")
    print("PASS: every_heavy_command_is_wrapped")


def timing_and_pressure_literals_live_only_in_the_budget():
    budget = BUDGET.read_text()
    found = {}
    for name in ("HOST_ROLLOUT_IO_AVG10_MAX", "HOST_ROLLOUT_IO_WAIT", "HOST_ROLLOUT_IO_POLL"):
        match = re.search(rf"^pub const {name}: (?:u32|Duration) = (?:ms\()?([0-9_]+)\)?;$", budget, re.M)
        require(match, f"fbx-budget does not define {name}")
        found[name] = int(match[1].replace("_", ""))
    require(6 < found["HOST_ROLLOUT_IO_AVG10_MAX"] < 20, "the bound must sit above the quiet reading (under 6) and below the measured pressure (20 to 37)")
    require(found["HOST_ROLLOUT_IO_POLL"] <= 5_000 and found["HOST_ROLLOUT_IO_WAIT"] >= 60_000, "poll and cap are out of range")
    text = HEAVY.read_text()
    for var in ("FBX_ROLLOUT_IO_AVG10_MAX", "FBX_ROLLOUT_IO_WAIT_MS", "FBX_ROLLOUT_IO_POLL_MS"):
        require(f"${{{var}:?" in text, f"heavy.sh does not require {var} from the operator side")
    rollout = ROLLOUT_SH.read_text()
    for name in ("HOST_ROLLOUT_IO_AVG10_MAX", "HOST_ROLLOUT_IO_WAIT", "HOST_ROLLOUT_IO_POLL"):
        require(name in rollout, f"pilot-rollout.sh does not pass {name}")
    for path in (HEAVY, *HOST.glob("*.sh")):
        require(not re.search(r"avg10\s*[<>=]+\s*[0-9]", path.read_text()), f"{path.name} holds a pressure literal")
    print("PASS: timing_and_pressure_literals_live_only_in_the_budget")


def the_runbook_names_both_sections():
    text = RUNBOOK.read_text()
    for heading in ("IO pressure during a rollout", "Writer stops during a rollout"):
        require(re.search(rf"^#+ {heading}$", text, re.M), f"docs/pilot-runbook.md has no section '{heading}'")
    print("PASS: the_runbook_names_both_sections")


def main():
    for test in (heavy_commands_run_at_idle_priority_through_the_helper, the_guard_waits_above_the_bound_and_goes_on_below_it,
                 the_guard_stops_at_the_cap_before_the_step_with_a_named_line, the_cap_is_total_across_steps_and_the_guard_runs_between_steps,
                 heavy_steps_never_run_at_the_same_time, an_unreadable_pressure_file_stops_the_step,
                 steps_after_the_exchange_is_replaced_skip_at_the_cap_and_finish):
        test()
    guarded_scripts_match_the_point_of_no_return()
    every_heavy_command_is_wrapped()
    timing_and_pressure_literals_live_only_in_the_budget()
    the_runbook_names_both_sections()


if __name__ == "__main__":
    main()
