import copy
import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "s1_gate.py"
RECORDED = ROOT / "check" / "fixtures" / "s1_sadf.json"
NAME = "s1_gate_judges_sysstats_samples"
MOUNT = "/boot/efi"
KERNEL_QUIET = "2026-11-26T07:17:20+0000 host kernel: EXT4-fs (nvme1n1): mounted filesystem with ordered data mode\n"


def stats(d):
    return d["sysstat"]["hosts"][0]["statistics"]


def main():
    if not CHECK.is_file():
        sys.exit(f"FAIL S-1 {NAME}: {CHECK.relative_to(ROOT)} is missing")
    recorded = json.loads(RECORDED.read_text())
    problems = []

    def judge(data, kernel=KERNEL_QUIET, mount=MOUNT, raw=None):
        with tempfile.TemporaryDirectory() as tmp:
            samples = Path(tmp) / "s1.json"
            samples.write_text(raw if raw is not None else json.dumps(data))
            log = Path(tmp) / "kernel.txt"
            log.write_text(kernel)
            r = subprocess.run([sys.executable, "-I", str(CHECK), str(samples), str(log), "--mount", mount], capture_output=True, text=True, timeout=60, check=False)
            return r.returncode, (r.stdout + r.stderr).strip()

    rc, said = judge(recorded)
    if rc != 0 or not said.startswith("PASS S-1"):
        problems.append(f"the real 5 s recording (spike 29) gave exit {rc}: {said[-300:]}")

    def changed(edit):
        d = copy.deepcopy(recorded)
        edit(d)
        return d

    def stat(i, **fields):
        def edit(d):
            for path, value in fields.items():
                node = stats(d)[i]
                *parents, leaf = path.split("__")
                for p in parents:
                    node = node[p]
                node[leaf] = value
        return edit

    breaks = [
        ("a 16 s gap", changed(lambda d: [stat(i, timestamp__time=f"07:17:{s}")(d) for i, s in ((2, 45), (3, 50))]), None, "gap of 16 s"),
        ("a 15 s gap is the bound", changed(lambda d: [stat(i, timestamp__time=f"07:17:{s}")(d) for i, s in ((2, 44), (3, 49))]), None, None),
        ("299 MiB available", changed(stat(1, memory__avail=299 * 1024)), None, "MemAvailable"),
        ("a swap-in", changed(stat(3, **{"swap-pages__pswpin": 0.2})), None, "swap-in"),
        ("the data volume at 61% at the end", changed(lambda d: next(f for f in stats(d)[-1]["filesystems"] if f["mountpoint"] == MOUNT).update({"%fsused": 61.0})), None, "61"),
        ("the mount missing from a sample", changed(lambda d: stats(d)[0].update(filesystems=[f for f in stats(d)[0]["filesystems"] if f["mountpoint"] != MOUNT])), None, MOUNT),
        ("an interval other than 5 s", changed(stat(0, timestamp__interval=1)), None, "interval"),
        ("a sample in local time", changed(stat(0, timestamp__utc=0)), None, "UTC"),
        ("no samples", changed(lambda d: d["sysstat"]["hosts"][0].update(statistics=[])), None, "no samples"),
        ("a sample with no MemAvailable", changed(lambda d: stats(d)[1]["memory"].pop("avail")), None, "avail"),
        ("an OOM kill in the kernel log", recorded, KERNEL_QUIET + "2026-11-26T07:17:30+0000 host kernel: Out of memory: Killed process 4242 (bitcoind)\n", "Out of memory"),
        ("an oom-kill line", recorded, "2026-11-26T07:17:30+0000 host kernel: oom-kill:constraint=CONSTRAINT_NONE,task=bitcoind,pid=4242\n", "oom-kill"),
    ]
    for what, data, kernel, says in breaks:
        rc, said = judge(data, kernel if kernel is not None else KERNEL_QUIET)
        if says is None:
            if rc != 0:
                problems.append(f"{what}: exit {rc} {said[-200:]!r}, not a PASS")
            continue
        if rc == 0 or not said.startswith("FAIL S-1") or says not in said:
            problems.append(f"{what} gave exit {rc} {said[-200:]!r}, not a FAIL S-1 naming {says!r}")
    rc, said = judge(None, raw="not json")
    if rc == 0 or not said.startswith("FAIL S-1"):
        problems.append(f"a file that is not sadf's JSON gave exit {rc}: {said[-200:]}")
    rc, said = judge(recorded, mount="/srv/bitcoin-testnet4")
    if rc == 0 or "/srv/bitcoin-testnet4" not in said:
        problems.append(f"a mount no sample holds gave exit {rc}: {said[-200:]}")

    if problems:
        print(f"FAIL S-1 {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS S-1 {NAME}: check/s1_gate.py passes sysstat 12.6.1's real 5 s recording (spike 29) and fails on: {', '.join(b[0] for b in breaks if b[3])} (and passes {', '.join(b[0] for b in breaks if not b[3])}), "
          f"a file that is not sadf's JSON, a mount no sample holds")


if __name__ == "__main__":
    main()
