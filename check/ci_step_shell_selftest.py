import os
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
HELPER = HERE / "ci_step_shell.sh"
CANCEL_BOUND_S = 7.0
OUTLIVED_BOUND_S = 9.0
HELD_S = 1.0
TIMES = []
START_BOUND_S = 30.0
TOOLS = ["bash", "setsid", "env", "timeout", "tail", "seq", "sleep", "grep", "tee", "nohup", "touch", "pkill", "pgrep"]
EXIT_CODE = {signal.SIGINT: 130, signal.SIGTERM: 143}

FAKE = r'''
import os
import signal
import subprocess
import sys
import time

signal.signal(signal.SIGINT, signal.SIG_DFL)
signal.signal(signal.SIGTERM, signal.SIG_DFL)
mode = os.environ.get("FAKE_MODE", "plain")
lines = int(os.environ.get("FAKE_LINES", "400"))
fail_at = int(os.environ.get("FAKE_FAIL_AT", "0"))
role = sys.argv[1] if len(sys.argv) > 1 else "cargo"


def stubborn():
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGPIPE, signal.SIG_IGN)


def emit(text):
    try:
        sys.stdout.write(text + "\n")
        sys.stdout.flush()
    except OSError:
        if mode == "plain":
            raise


if role == "child":
    depth = int(sys.argv[2])
    if depth == 0 and mode == "ignore":
        stubborn()
    kids = [subprocess.Popen([sys.executable, "-I", __file__, "child", "0"])] if depth > 0 else []
    if kids and fail_at:
        signal.signal(signal.SIGTERM, lambda *_: (kids[0].kill(), kids[0].wait(), os._exit(143)))
    for n in range(3 * lines):
        emit(f"child{depth} tick {n}")
        time.sleep(0.05)
    for k in kids:
        k.wait()
    sys.exit(0)

if mode == "stubborn":
    stubborn()
kids = [subprocess.Popen([sys.executable, "-I", __file__, "child", "1"]),
        subprocess.Popen([sys.executable, "-I", __file__, "child", "0"])]
for n in range(lines):
    emit(f"seq {n}")
    if fail_at and n == fail_at:
        for k in kids:
            k.terminate()
            k.wait()
        sys.exit(101)
    time.sleep(0.02)
for k in kids:
    k.wait()
sys.exit(0)
'''

PIPELINE = 'python3 -I "$FAKE" 2>&1 | tee "$RUNNER_TEMP/cargo-test.log"\ntouch "$RUNNER_TEMP/next-line-ran"\n'


def fail(message):
    sys.exit(f"FAIL: {message}")


def require_tools():
    for tool in TOOLS:
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    probe = subprocess.run(["env", "--default-signal=INT", "true"], capture_output=True)
    if probe.returncode != 0:
        fail("env --default-signal (coreutils 8.31 or later) is required")
    if not hasattr(os, "pidfd_open"):
        fail("os.pidfd_open (Linux 5.3 or later) is required")
    if not HELPER.is_file():
        fail(f"there is no {HELPER.relative_to(HERE.parent)}")


def stat(pid):
    try:
        text = Path(f"/proc/{pid}/stat").read_text()
    except OSError:
        return None
    return text[text.rindex(")") + 2:].split()


def marked(marker, skip):
    found = []
    needle = f"STEP_SELFTEST_ID={marker}".encode()
    for entry in os.listdir("/proc"):
        if not entry.isdigit() or int(entry) in skip:
            continue
        try:
            environ = Path(f"/proc/{entry}/environ").read_bytes()
        except OSError:
            continue
        if needle not in environ.split(b"\0"):
            continue
        fields = stat(entry)
        if fields is not None and fields[0] != "Z":
            found.append(int(entry))
    return found


class Step:
    def __init__(self, work, body, env=None, shell=None, fifo=False):
        self.work = work
        self.marker = uuid.uuid4().hex
        self.temp = work / self.marker
        self.temp.mkdir()
        if fifo:
            os.mkfifo(self.temp / "fifo")
        script = self.temp / "step.sh"
        script.write_text(body)
        fake = work / "fake.py"
        if not fake.exists():
            fake.write_text(FAKE)
        self.env = dict(os.environ)
        self.env.update({"STEP_SELFTEST_ID": self.marker, "RUNNER_TEMP": str(self.temp), "FAKE": str(fake)})
        self.env.update(env or {})
        argv = shell or ["bash", "--noprofile", "--norc", str(HELPER)]
        self.lines = []
        self.seen = threading.Event()
        self.proc = subprocess.Popen(argv + [str(script)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, env=self.env, cwd=self.temp)
        self.proc.stdin.close()
        self.fd = os.pidfd_open(self.proc.pid)
        self.readers = [threading.Thread(target=self.read, args=(s,), daemon=True) for s in (self.proc.stdout, self.proc.stderr)]
        for r in self.readers:
            r.start()

    def read(self, stream):
        for raw in iter(stream.readline, b""):
            line = raw.decode(errors="replace").rstrip("\n")
            self.lines.append(line)
            if line == "seq 20":
                self.seen.set()

    def exited_within(self, seconds):
        ready = select.poll()
        ready.register(self.fd, select.POLLIN)
        return bool(ready.poll(seconds * 1000))

    def finish(self):
        rc = self.proc.wait()
        for r in self.readers:
            r.join(START_BOUND_S)
        return rc

    def text(self):
        return "\n".join(self.lines)

    def ran(self, name):
        return (self.temp / name).exists()

    def sweep(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait()
        for pid in marked(self.marker, set()):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        os.close(self.fd)


def wait_ready(step, name, least, ready_file, check=None):
    deadline = time.monotonic() + START_BOUND_S
    while time.monotonic() < deadline:
        started = step.ran(ready_file) if ready_file else step.seen.is_set()
        tracked = marked(step.marker, {step.proc.pid})
        if started and len(tracked) >= least and (check is None or check(step, tracked)):
            return tracked
        if step.proc.poll() is not None:
            break
        time.sleep(0.02)
    fail(f"{name}: the step did not start its {least} processes within {START_BOUND_S} s: {step.text()[-400:]}")


def cancel(work, name, mode="plain", body=PIPELINE, lines="400", least=5, ready_file=None, signals=((signal.SIGINT, 0.0),), shell=None, keep=(), fifo=False, env=None, bound=CANCEL_BOUND_S, check=None):
    extra = {"FAKE_MODE": mode, "FAKE_LINES": lines}
    extra.update(env or {})
    step = Step(work, body, extra, shell=shell, fifo=fifo)
    try:
        tracked = wait_ready(step, name, least, ready_file, check)
        fds = {}
        for pid in tracked:
            try:
                fds[pid] = os.pidfd_open(pid)
            except ProcessLookupError:
                pass
        start = time.monotonic()
        for sig, pause in signals:
            if pause:
                time.sleep(pause)
            os.kill(step.proc.pid, sig)
        if not step.exited_within(bound):
            fail(f"{name}: the step shell was still running {bound} s after SIGINT")
        took = time.monotonic() - start
        ready = select.poll()
        for fd in fds.values():
            ready.register(fd, select.POLLIN)
        gone = {fd for fd, _ in ready.poll(0)}
        alive = [pid for pid, fd in fds.items() if fd not in gone]
        alive += [pid for pid in marked(step.marker, {step.proc.pid}) if pid not in alive]
        for fd in fds.values():
            os.close(fd)
        if alive:
            fail(f"{name}: {len(alive)} of the step's processes were alive when its shell's exit was seen: {alive}")
        rc = step.finish()
        want = EXIT_CODE[signals[0][0]]
        if rc != want:
            fail(f"{name}: a step cancelled by {signals[0][0].name} exited {rc}, not {want}")
        if step.ran("next-line-ran"):
            fail(f"{name}: the line after the cancelled command ran")
        for file in keep:
            if not step.ran(file):
                fail(f"{name}: {file} was not written before the step ended: {step.text()[-400:]}")
        TIMES.append((name, took))
        return len(tracked), step
    finally:
        step.sweep()


CALLED = """trap 'touch "$RUNNER_TEMP/trap-start"; sleep 1; touch "$RUNNER_TEMP/trap-done"' EXIT
touch "$RUNNER_TEMP/ready"
sleep 30
"""

FINALLY = """import os
import pathlib
import time

temp = pathlib.Path(os.environ["RUNNER_TEMP"])
(temp / "ready").touch()
try:
    time.sleep(30)
finally:
    (temp / "fin").write_text("fin")
"""


def early_signal_helper(work):
    lines = HELPER.read_text().splitlines(keepends=True)
    at = [i for i, line in enumerate(lines) if "setsid env" in line]
    if len(at) != 1:
        fail(f"{HELPER.name} has {len(at)} lines with the 'setsid env' call, not 1: the early-signal copy cannot be made")
    lines.insert(at[0] + 1, 'touch "$RUNNER_TEMP/forked"\nuntil [ -e "$RUNNER_TEMP/release" ]; do read -r -t 0.05 _ <> "$RUNNER_TEMP/fifo" || true; done\n')
    copy = work / "early-signal-helper.sh"
    copy.write_text("".join(lines))
    return copy


def held_helper(work):
    lines = HELPER.read_text().splitlines(keepends=True)
    at = [i for i, line in enumerate(lines) if line.startswith("setsid env ") and line.rstrip().endswith("&")]
    if len(at) != 1:
        fail(f"{HELPER.name} has {len(at)} 'setsid env ... &' lines, not 1: the held copy cannot be made")
    call = lines[at[0]].rstrip()[:-1].strip()
    lines[at[0]] = '{ touch "$RUNNER_TEMP/held"; until [ -e "$RUNNER_TEMP/release" ]; do read -r -t 0.05 _ <> "$RUNNER_TEMP/fifo" || true; done; exec ' + call + '; } &\n'
    copy = work / "held-helper.sh"
    copy.write_text("".join(lines))
    return copy


def held_before_setsid(work):
    name = "INT before setsid has made the session"
    body = 'touch "$RUNNER_TEMP/ready"\nsleep 30\ntouch "$RUNNER_TEMP/next-line-ran"\n'
    step = Step(work, body, shell=["bash", "--noprofile", "--norc", str(held_helper(work))], fifo=True)
    try:
        deadline = time.monotonic() + START_BOUND_S
        while not step.ran("held"):
            if time.monotonic() > deadline or step.proc.poll() is not None:
                fail(f"{name}: the held child never said it was held: {step.text()[-400:]}")
            time.sleep(0.02)
        start = time.monotonic()
        os.kill(step.proc.pid, signal.SIGINT)
        early = step.exited_within(HELD_S)
        (step.temp / "release").touch()
        if early:
            deadline = time.monotonic() + START_BOUND_S
            while not step.ran("ready") and time.monotonic() < deadline:
                time.sleep(0.02)
            alive = marked(step.marker, {step.proc.pid})
            fail(f"{name}: the helper exited while the child was held, and then the step ran: {len(alive)} of its processes alive")
        if not step.exited_within(CANCEL_BOUND_S):
            fail(f"{name}: the step shell was still running {CANCEL_BOUND_S} s after SIGINT")
        took = time.monotonic() - start
        alive = marked(step.marker, {step.proc.pid})
        if alive:
            fail(f"{name}: {len(alive)} of the step's processes were alive when its shell's exit was seen: {alive}")
        rc = step.finish()
        if rc != 130:
            fail(f"{name}: the step exited {rc}, not 130")
        if step.ran("next-line-ran"):
            fail(f"{name}: the line after the cancelled command ran")
        TIMES.append((name, took))
    finally:
        step.sweep()


def timeout_has_its_group(step, tracked):
    procs = {}
    for pid in tracked:
        fields = stat(pid)
        comm = Path(f"/proc/{pid}/comm").read_text().strip() if fields else ""
        if fields:
            procs[pid] = (comm, int(fields[1]), int(fields[2]), int(fields[3]))
    leaders = [p for p, (_, _, pgrp, sid) in procs.items() if p == sid]
    if len(leaders) != 1:
        return False
    leader_group = procs[leaders[0]][2]
    timeouts = [p for p, (comm, _, pgrp, sid) in procs.items() if comm == "timeout" and pgrp != leader_group and sid == leaders[0]]
    return any(comm == "sleep" and ppid in timeouts for comm, ppid, _, _ in procs.values())


def outlived_kill_bin(work, tag="outlived", pgrep="#!/bin/sh\necho 999999\nexit 0\n"):
    bin_dir = work / f"bin-{tag}"
    bin_dir.mkdir()
    for tool in TOOLS + ["python3", "kill", "true"]:
        found = shutil.which(tool)
        if found and tool != "pgrep":
            os.symlink(found, bin_dir / tool)
    (bin_dir / "pgrep").write_text(pgrep)
    (bin_dir / "pgrep").chmod(0o755)
    return bin_dir


def plain_run(work, name, body, env, want_rc, want_next):
    step = Step(work, body, env)
    try:
        if not step.exited_within(START_BOUND_S):
            fail(f"{name}: the step did not end within {START_BOUND_S} s")
        rc = step.finish()
        if rc != want_rc:
            fail(f"{name}: the step exited {rc}, not {want_rc}: {step.text()[-400:]}")
        if step.ran("next-line-ran") != want_next:
            fail(f"{name}: the next line {'did not run' if want_next else 'ran'}")
        return step
    finally:
        step.sweep()


def background_lives(work):
    body = 'nohup python3 -I "$FAKE" child 0 > "$RUNNER_TEMP/bg.log" 2>&1 &\necho "$!" > "$RUNNER_TEMP/bg.pid"\n'
    step = Step(work, body, {"FAKE_MODE": "plain", "FAKE_LINES": "400"})
    try:
        if not step.exited_within(START_BOUND_S):
            fail(f"a step that starts a background process did not end within {START_BOUND_S} s")
        rc = step.finish()
        if rc != 0:
            fail(f"a step that starts a background process exited {rc}: {step.text()[-400:]}")
        pid = int((step.temp / "bg.pid").read_text())
        try:
            fd = os.pidfd_open(pid)
        except ProcessLookupError:
            fail("a step's nohup background process was gone when the step ended")
        ready = select.poll()
        ready.register(fd, select.POLLIN)
        died = bool(ready.poll(0))
        os.close(fd)
        if died:
            fail("a step's nohup background process was gone when the step ended")
    finally:
        step.sweep()


def interrupt_trap_kept(work):
    body = "trap 'echo int-trap' INT\ntrap -p INT\ngrep SigIgn /proc/self/status\n"
    step = Step(work, body)
    try:
        if not step.exited_within(START_BOUND_S):
            fail(f"a step that sets an INT trap did not end within {START_BOUND_S} s")
        rc = step.finish()
        out = step.text()
        if rc != 0:
            fail(f"a step that sets an INT trap exited {rc}: {out}")
        if "trap -- 'echo int-trap' SIGINT" not in out:
            fail(f"a step's INT trap was not set: {out}")
        masks = [line.split()[1] for line in step.lines if line.startswith("SigIgn:")]
        if len(masks) != 1:
            fail(f"a step's child printed no SigIgn line: {out}")
        if int(masks[0], 16) & 0x6:
            fail(f"a step's child ignores SIGINT or SIGQUIT (SigIgn {masks[0]})")
    finally:
        step.sweep()


def missing_tool(work, name, drop, stub, says):
    bin_dir = work / f"bin-{name}"
    bin_dir.mkdir()
    for tool in TOOLS + ["python3", "kill"]:
        found = shutil.which(tool)
        if tool != drop and found:
            os.symlink(found, bin_dir / tool)
    if stub:
        (bin_dir / "env").unlink()
        (bin_dir / "env").write_text(f'#!{shutil.which("bash")}\ncase "$1" in --default-signal*) echo "env: unrecognized option \'$1\'" >&2; exit 125 ;; esac\nexec {shutil.which("env")} "$@"\n')
        (bin_dir / "env").chmod(0o755)
    body = 'touch "$RUNNER_TEMP/next-line-ran"\n'
    step = Step(work, body, {"PATH": str(bin_dir)}, shell=[shutil.which("bash"), "--noprofile", "--norc", str(HELPER)])
    try:
        if not step.exited_within(START_BOUND_S):
            fail(f"{name}: the step did not end within {START_BOUND_S} s")
        rc = step.finish()
        if rc == 0:
            fail(f"{name}: the step passed")
        if step.ran("next-line-ran"):
            fail(f"{name}: the script ran")
        if says not in step.text():
            fail(f"{name}: the step did not say '{says}': {step.text()}")
    finally:
        step.sweep()


def main():
    require_tools()
    with tempfile.TemporaryDirectory(prefix="ci-step-shell-") as tmp:
        work = Path(tmp)
        n, _ = cancel(work, "a cancelled pipeline", "plain")
        print(f"PASS: a cancelled cargo-shaped pipeline: all {n} of its processes were gone when the step shell's exit was seen")
        n, _ = cancel(work, "a grandchild that ignores INT and TERM", "ignore")
        print(f"PASS: a grandchild that ignores INT and TERM: all {n} processes were gone when the step shell's exit was seen")
        n, _ = cancel(work, "a script that ignores TERM over a stubborn child", "stubborn",
                   body="trap '' TERM\n" + PIPELINE, lines="700")
        print(f"PASS: a script that ignores TERM over a child that ignores both: the step ended within {CANCEL_BOUND_S} s, all {n} processes gone, the next line never ran")
        plain_run(work, "a failing pipefail pipeline", "set -o pipefail\n" + PIPELINE, {"FAKE_FAIL_AT": "30"}, 101, False)
        plain_run(work, "a passing pipeline", "set -o pipefail\n" + PIPELINE, {"FAKE_LINES": "40"}, 0, True)
        print("PASS: a failing pipefail pipeline gives the step exit 101 and stops it; a passing one gives 0 and runs on")
        background_lives(work)
        print("PASS: a nohup background process from a step that passes is alive after the step")
        interrupt_trap_kept(work)
        print("PASS: a step's INT trap is set and its child ignores neither SIGINT nor SIGQUIT")
        missing_tool(work, "no setsid", "setsid", False, "setsid is required")
        missing_tool(work, "an env without --default-signal", None, True, "env --default-signal (coreutils 8.31 or later) is required")
        print("PASS: without setsid, or with an env that lacks --default-signal, the step fails before its script runs")
        n, _ = cancel(work, "a timeout in the body", body='touch "$RUNNER_TEMP/ready"\ntimeout 60 sleep 60\ntouch "$RUNNER_TEMP/next-line-ran"\n', least=3, ready_file="ready", check=timeout_has_its_group)
        print(f"PASS: a body that runs timeout, which makes its own process group: all {n} processes of the session were gone after INT")
        (work / "called.sh").write_text(CALLED)
        n, _ = cancel(work, "a called script's EXIT trap", body=f'bash "{work / "called.sh"}"\ntouch "$RUNNER_TEMP/next-line-ran"\n', least=3, ready_file="ready", keep=("trap-start", "trap-done"))
        print(f"PASS: a called script's EXIT trap that needs 1 s ran to its end, and all {n} processes were gone")
        (work / "finally.py").write_text(FINALLY)
        n, _ = cancel(work, "a Python finally", body=f'python3 -I "{work / "finally.py"}"\ntouch "$RUNNER_TEMP/next-line-ran"\n', least=2, ready_file="ready", keep=("fin",))
        print(f"PASS: a Python finally wrote its file after INT, and all {n} processes were gone")
        copy = early_signal_helper(work)
        step_body = 'touch "$RUNNER_TEMP/ready"\nsleep 30\ntouch "$RUNNER_TEMP/next-line-ran"\n'
        n, _ = cancel(work, "INT between the fork and pg=$!", body=step_body, least=2, ready_file="ready", shell=["bash", "--noprofile", "--norc", str(copy)], fifo=True, check=lambda step, _: step.ran("forked"))
        print(f"PASS: INT just after the fork, while the helper is held before pg=$!: exit 130 and all {n} processes were gone")
        held_before_setsid(work)
        print("PASS: INT while the child is held before setsid: the helper waits for it, then nothing is left, exit 130")
        n, _ = cancel(work, "INT then TERM 0.1 s later", body="trap '' INT\n" + step_body, least=2, ready_file="ready", signals=((signal.SIGINT, 0.0), (signal.SIGTERM, 0.1)))
        print(f"PASS: INT, then TERM 0.1 s later: exit 130 and all {n} processes were gone")
        n, step = cancel(work, "a process that outlives KILL", body=step_body, least=2, ready_file="ready", env={"PATH": str(outlived_kill_bin(work))}, bound=OUTLIVED_BOUND_S)
        said = [line for line in step.lines if "process(es) of the step outlived KILL" in line]
        if said != ["1 process(es) of the step outlived KILL"]:
            fail(f"a process that outlives KILL (pgrep stub): the helper did not say one line '1 process(es) of the step outlived KILL': {step.text()[-400:]}")
        print("PASS: when pgrep (a stub) still sees a process after KILL, the helper says one line with the count")
        n, step = cancel(work, "pgrep fails", body="trap '' INT TERM\n" + step_body, least=2, ready_file="ready", env={"PATH": str(outlived_kill_bin(work, "pgrep-fails", "#!/bin/sh\nexit 2\n"))}, bound=OUTLIVED_BOUND_S)
        if "failed (exit 2)" not in step.text():
            fail(f"pgrep fails: the helper did not report pgrep's exit 2: {step.text()[-400:]}")
        print(f"PASS: when pgrep fails (a stub, exit 2) the stop reports it and goes on to KILL: all {n} processes gone, exit 130")
        for name, took in TIMES:
            print(f"time: {name}: the step shell ended {took:.2f} s after the first signal, bound {OUTLIVED_BOUND_S if name in ('a process that outlives KILL', 'pgrep fails') else CANCEL_BOUND_S} s")


if __name__ == "__main__":
    main()
