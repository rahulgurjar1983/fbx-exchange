import copy
import json
import subprocess
import sys
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "s1_gate.py"
RECORDED = ROOT / "check" / "fixtures" / "s1_sadf.json"
NAME = "s1_gate_judges_sysstats_samples"
COVER = "s1_covers_the_sync_and_the_hour_after"
NODE = "s1_judges_the_mount_from_the_nodes_start"
MOUNT = "/boot/efi"
BOOT = "2026-11-26T07:17:20+0000 host kernel: EXT4-fs (nvme1n1): mounted filesystem with ordered data mode\n"
MARKER = "2026-11-26T08:18:25+00:00 host kernel: fbx-s1-end\n"
KERNEL_QUIET = BOOT + MARKER
START = "2026-11-26T07:17:24Z"
END = "2026-11-26T07:18:24Z"
LATER = "2026-11-26T07:17:39Z"
FIRST = datetime(2026, 11, 26, 7, 17, 24, tzinfo=timezone.utc)
COUNT = (60 + 3600) // 5 + 2


def stats(d):
    return d["sysstat"]["hosts"][0]["statistics"]


def at(sample, when):
    sample["timestamp"]["date"] = f"{when:%Y-%m-%d}"
    sample["timestamp"]["time"] = f"{when:%H:%M:%S}"


def series(recorded):
    real = stats(recorded)
    d = copy.deepcopy(recorded)
    d["sysstat"]["hosts"][0]["statistics"] = []
    for i in range(COUNT):
        s = copy.deepcopy(real[i % len(real)])
        at(s, FIRST + timedelta(seconds=5 * i))
        stats(d).append(s)
    return d


def shifted(d, start, seconds):
    for s in stats(d)[start:]:
        when = datetime.strptime(f"{s['timestamp']['date']} {s['timestamp']['time']}", "%Y-%m-%d %H:%M:%S") + timedelta(seconds=seconds)
        at(s, when)


def dropped(d, indices):
    d["sysstat"]["hosts"][0]["statistics"] = [s for i, s in enumerate(stats(d)) if i not in indices]


def main():
    if not CHECK.is_file():
        sys.exit(f"FAIL S-1 {NAME}: {CHECK.relative_to(ROOT)} is missing")
    real = json.loads(RECORDED.read_text())
    if len(stats(real)) < 2 or [s["timestamp"]["time"] for s in stats(real)][0] != f"{FIRST:%H:%M:%S}":
        sys.exit(f"FAIL S-1 {NAME}: {RECORDED.relative_to(ROOT)} is not spike 29's recording from {FIRST:%H:%M:%S}Z")
    recorded = series(real)
    problems = []

    def judge(data, kernel=KERNEL_QUIET, mount=MOUNT, raw=None, sync=("--sync-start", START, "--sync-end", END)):
        with tempfile.TemporaryDirectory() as tmp:
            samples = Path(tmp) / "s1.json"
            samples.write_text(raw if raw is not None else json.dumps(data))
            log = Path(tmp) / "kernel.txt"
            log.write_text(kernel)
            r = subprocess.run([sys.executable, "-I", str(CHECK), str(samples), str(log), "--mount", mount, *sync], capture_output=True, text=True, timeout=60, check=False)
            return r.returncode, (r.stdout + r.stderr).strip()

    rc, said = judge(recorded)
    if rc != 0 or not said.startswith("PASS S-1"):
        problems.append(f"the real 5 s recording (spike 29), repeated over the sync and the hour after, gave exit {rc}: {said[-300:]}")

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
        ("a 16 s gap", changed(lambda d: (dropped(d, {2, 3}), shifted(d, 2, 1))), None, "gap of 16 s"),
        ("a 15 s gap is the bound", changed(lambda d: dropped(d, {2, 3})), None, None),
        ("samples going back in time", changed(stat(3, timestamp__time="07:17:30")), None, "gap of"),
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

    cover = [
        ("one good sample", changed(lambda d: d["sysstat"]["hosts"][0].update(statistics=stats(d)[0:1])), KERNEL_QUIET, None, "before an hour after --sync-end"),
        ("spike 29's four samples alone", real, KERNEL_QUIET, None, "before an hour after --sync-end"),
        ("samples that start after --sync-start", recorded, KERNEL_QUIET, ("--sync-start", "2026-11-26T07:17:19Z", "--sync-end", END), "after --sync-start"),
        ("samples that end before the hour after --sync-end", changed(lambda d: dropped(d, {COUNT - 1, COUNT - 2})), KERNEL_QUIET, None, "before an hour after --sync-end"),
        ("samples that end before the hour after a later --sync-end", recorded, KERNEL_QUIET, ("--sync-start", START, "--sync-end", "2026-11-26T07:18:35Z"), "before an hour after --sync-end"),
        ("an empty kernel log", recorded, "", None, "kernel log is empty"),
        ("a kernel log that starts after --sync-start", recorded, MARKER, None, "kernel log starts"),
        ("a kernel log that ends before the hour after --sync-end", recorded, BOOT, None, "kernel log ends"),
        ("a kernel line with no time", recorded, BOOT + "kernel: no stamp\n" + MARKER, None, "no time"),
        ("--sync-end before --sync-start", recorded, KERNEL_QUIET, ("--sync-start", END, "--sync-end", START), "not after --sync-start"),
        ("--sync-end equal to --sync-start", recorded, KERNEL_QUIET, ("--sync-start", START, "--sync-end", START), "not after --sync-start"),
        ("a --sync-start that is not UTC", recorded, KERNEL_QUIET, ("--sync-start", "2026-11-26T07:17:24+11:00", "--sync-end", END), "not a UTC time"),
        ("no --sync-start", recorded, KERNEL_QUIET, ("--sync-end", END), "--sync-start"),
        ("no --sync-end", recorded, KERNEL_QUIET, ("--sync-start", START), "--sync-end"),
    ]
    for what, data, kernel, sync, says in cover:
        rc, said = judge(data, kernel, sync=sync or ("--sync-start", START, "--sync-end", END))
        if rc == 0 or says not in said:
            problems.append(f"{COVER}: {what} gave exit {rc} {said[-200:]!r}, not a failure naming {says!r}")
    rc, said = judge(recorded, BOOT + "    a continuation line\n" + MARKER)
    if rc != 0:
        problems.append(f"{COVER}: an indented continuation line in the kernel log gave exit {rc}: {said[-200:]}")

    def unmounted(indices):
        def edit(d):
            for i in indices:
                stats(d)[i].update(filesystems=[f for f in stats(d)[i]["filesystems"] if f["mountpoint"] != MOUNT])
        return edit

    later = ("--sync-start", LATER, "--sync-end", END)
    node = [
        ("samples before --sync-start without the mount", changed(unmounted({0, 1, 2})), later, None),
        ("a sample at --sync-start without the mount", changed(unmounted({0, 1, 2, 3})), later, "sample 3 at 07:17:39Z holds 0 entries"),
        ("a sample after --sync-start without the mount", changed(unmounted({0, 1, 2, COUNT - 5})), later, f"sample {COUNT - 5} at"),
        ("a gap before --sync-start", changed(lambda d: (unmounted({0})(d), dropped(d, {1, 2, 3}))), ("--sync-start", "2026-11-26T07:17:49Z", "--sync-end", END), "gap of 20 s"),
        ("samples that start after --sync-start", changed(lambda d: dropped(d, {0})), ("--sync-start", START, "--sync-end", END), "after --sync-start"),
    ]
    for what, data, sync, says in node:
        rc, said = judge(data, sync=sync)
        if says is None:
            if rc != 0 or not said.startswith("PASS S-1"):
                problems.append(f"{NODE}: {what} gave exit {rc} {said[-200:]!r}, not a PASS")
            continue
        if rc == 0 or not said.startswith("FAIL S-1") or says not in said:
            problems.append(f"{NODE}: {what} gave exit {rc} {said[-200:]!r}, not a FAIL S-1 naming {says!r}")

    if problems:
        print(f"FAIL S-1 {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS S-1 {NAME}: check/s1_gate.py passes sysstat 12.6.1's real 5 s recording (spike 29) and fails on: {', '.join(b[0] for b in breaks if b[3])} (and passes {', '.join(b[0] for b in breaks if not b[3])}), "
          f"a file that is not sadf's JSON, a mount no sample holds")
    print(f"PASS S-1 {COVER}: check/s1_gate.py fails unless the samples run from --sync-start to an hour after --sync-end and the kernel log's first and last lines lie outside that span; "
          f"refused: {', '.join(c[0] for c in cover)}")
    print(f"PASS S-1 {NODE}: check/s1_gate.py requires the mount only from --sync-start, the node's start; passes {', '.join(n[0] for n in node if not n[3])}; "
          f"fails on: {', '.join(n[0] for n in node if n[3])}")


if __name__ == "__main__":
    main()
