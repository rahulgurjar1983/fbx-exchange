import os
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
HELPER = HERE / "ci_step_shell.sh"
CANCEL_BOUND_S = 7.0
START_BOUND_S = 30.0
TOOLS = ["bash", "setsid", "env", "timeout", "tail", "seq", "sleep", "grep", "tee", "nohup", "touch"]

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
    def __init__(self, work, body, env=None, shell=None):
        self.work = work
        self.marker = uuid.uuid4().hex
        self.temp = work / self.marker
        self.temp.mkdir()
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


def cancel(work, name, mode, body=PIPELINE, lines="400", least=5):
    step = Step(work, body, {"FAKE_MODE": mode, "FAKE_LINES": lines})
    try:
        if not step.seen.wait(START_BOUND_S):
            fail(f"{name}: the step printed no 'seq 20' within {START_BOUND_S} s: {step.text()[-400:]}")
        tracked = marked(step.marker, {step.proc.pid})
        if len(tracked) < least:
            fail(f"{name}: only {len(tracked)} of the {least} processes the command starts were running at the cancel")
        fds = {}
        for pid in tracked:
            try:
                fds[pid] = os.pidfd_open(pid)
            except ProcessLookupError:
                pass
        os.kill(step.proc.pid, signal.SIGINT)
        if not step.exited_within(CANCEL_BOUND_S):
            fail(f"{name}: the step shell was still running {CANCEL_BOUND_S} s after SIGINT")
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
        if rc == 0:
            fail(f"{name}: a cancelled step exited 0")
        if step.ran("next-line-ran"):
            fail(f"{name}: the line after the cancelled command ran")
        return len(tracked)
    finally:
        step.sweep()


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
        n = cancel(work, "a cancelled pipeline", "plain")
        print(f"PASS: a cancelled cargo-shaped pipeline: all {n} of its processes were gone when the step shell's exit was seen")
        n = cancel(work, "a grandchild that ignores INT and TERM", "ignore")
        print(f"PASS: a grandchild that ignores INT and TERM: all {n} processes were gone when the step shell's exit was seen")
        n = cancel(work, "a script that ignores TERM over a stubborn child", "stubborn",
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


if __name__ == "__main__":
    main()
