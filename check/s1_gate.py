import argparse
import json
import re
import sys
from datetime import datetime, timezone

INTERVAL_S = 5
GAP_S = 15
FLOOR_KIB = 300 * 1024
FULL_PERCENT = 60.0
AFTER_S = 3600
KERNEL_TIME = re.compile(r"^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})([+-])(\d{2}):?(\d{2}) ")
OOM = re.compile(r"Out of memory|oom-kill|oom_reaper|invoked oom-killer")


def fail(problems):
    print(f"FAIL S-1: {'; '.join(problems)}")
    sys.exit(1)


def utc(value, flag):
    try:
        return datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc).timestamp()
    except ValueError:
        raise argparse.ArgumentTypeError(f"{flag} {value!r} is not a UTC time YYYY-MM-DDTHH:MM:SSZ") from None


def stamp_of(t):
    return f"{datetime.fromtimestamp(t, timezone.utc):%Y-%m-%dT%H:%M:%S}Z"


def kernel_times(kernel):
    times, problems = [], []
    for line in kernel.splitlines():
        if not line.strip() or line[0].isspace():
            continue
        m = KERNEL_TIME.match(line)
        if not m:
            problems.append(f"the kernel log has a line with no time (journalctl -k -o short-iso): {line.strip()[:120]}")
            continue
        offset = (int(m[3]) * 3600 + int(m[4]) * 60) * (1 if m[2] == "+" else -1)
        times.append(datetime.strptime(m[1], "%Y-%m-%dT%H:%M:%S").replace(tzinfo=timezone.utc).timestamp() - offset)
    return times, problems


def coverage(times, kernel, start, end):
    if end <= start:
        return [f"--sync-end {stamp_of(end)} is not after --sync-start {stamp_of(start)}"]
    until = end + AFTER_S
    problems = []
    if times and times[0] > start:
        problems.append(f"the samples start at {stamp_of(times[0])}, after --sync-start {stamp_of(start)}")
    if times and times[-1] < until:
        problems.append(f"the samples end at {stamp_of(times[-1])}, before an hour after --sync-end ({stamp_of(until)})")
    stamps, bad = kernel_times(kernel)
    problems += bad[:3]
    if not stamps:
        problems.append("the kernel log is empty (journalctl -k -b -o short-iso)")
        return problems
    if min(stamps) > start:
        problems.append(f"the kernel log starts at {stamp_of(min(stamps))}, after --sync-start {stamp_of(start)} (read it with -b)")
    if max(stamps) < until:
        problems.append(f"the kernel log ends at {stamp_of(max(stamps))}, before an hour after --sync-end ({stamp_of(until)}; write the fbx-s1-end marker)")
    return problems


def judge(data, kernel, mount, start, end):
    try:
        hosts = data["sysstat"]["hosts"]
        samples = hosts[0]["statistics"]
    except (KeyError, IndexError, TypeError):
        return ["the samples file is not sadf -j's JSON (sysstat.hosts[0].statistics)"], None
    if len(hosts) != 1:
        return [f"the samples file holds {len(hosts)} hosts, not one"], None
    if not samples:
        return ["no samples"] + coverage([], kernel, start, end), None
    problems, times, low, last_used = [], [], None, None
    for i, s in enumerate(samples):
        try:
            stamp = s["timestamp"]
            if stamp.get("utc") != 1:
                problems.append(f"sample {i} is not in UTC (sadf without -t prints UTC)")
                continue
            if stamp.get("interval") != INTERVAL_S:
                problems.append(f"sample {i} has interval {stamp.get('interval')} s, not sadc's {INTERVAL_S} s")
            when = datetime.strptime(f"{stamp['date']} {stamp['time']}", "%Y-%m-%d %H:%M:%S").replace(tzinfo=timezone.utc).timestamp()
            times.append(when)
            avail = s["memory"]["avail"]
            low = avail if low is None else min(low, avail)
            if avail < FLOOR_KIB:
                problems.append(f"sample {i} at {stamp['time']}Z has MemAvailable {avail} kB, under {FLOOR_KIB} kB (300 MiB)")
            if s["swap-pages"]["pswpin"] > 0:
                problems.append(f"sample {i} at {stamp['time']}Z has a swap-in ({s['swap-pages']['pswpin']} pages/s)")
            if when < start:
                continue
            fs = [f for f in s.get("filesystems") or [] if f.get("mountpoint") == mount]
            if len(fs) != 1:
                problems.append(f"sample {i} at {stamp['time']}Z holds {len(fs)} entries for {mount}, not one")
            else:
                last_used = fs[0]["%fsused"]
        except (KeyError, TypeError, ValueError) as e:
            problems.append(f"sample {i} lacks a field: {type(e).__name__} {e} (memory.avail, swap-pages.pswpin, filesystems, timestamp)")
    gaps = [(b - a, a) for a, b in zip(times, times[1:]) if b - a > GAP_S or b <= a]
    for size, since in gaps[:3]:
        problems.append(f"a gap of {int(size)} s between samples from {datetime.fromtimestamp(since, timezone.utc):%H:%M:%S}Z, over {GAP_S} s")
    if last_used is not None and last_used > FULL_PERCENT:
        problems.append(f"{mount} is {last_used}% used in the last sample, over {FULL_PERCENT:g}%")
    problems += coverage(times, kernel, start, end)
    for line in kernel.splitlines():
        if OOM.search(line):
            problems.append(f"the kernel log has an OOM line: {line.strip()[:160]}")
            break
    summary = None
    if times:
        summary = (f"{len(samples)} samples every {INTERVAL_S} s from {stamp_of(times[0])} to {stamp_of(times[-1])}, covering the sync "
                   f"{stamp_of(start)} to {stamp_of(end)} and the hour after, the kernel log over the same span, no gap over {GAP_S} s, MemAvailable at least {low} kB, no swap-in, "
                   f"{mount} in every sample from {stamp_of(start)} and {last_used}% used at the end, no OOM line in the kernel log")
    return problems, summary


def main():
    parser = argparse.ArgumentParser(description="S-1 (plan 1zb section 8): judge sysstat's 5 s samples (sadf -j ... -- -r -W -q ALL -F MOUNT) and the kernel log.")
    parser.add_argument("samples")
    parser.add_argument("kernel_log", help="journalctl -k -b -o short-iso, after the fbx-s1-end marker")
    parser.add_argument("--mount", required=True, help="the node's data volume mount, /srv/bitcoin-testnet4")
    parser.add_argument("--sync-start", required=True, type=lambda v: utc(v, "--sync-start"), help="when the node started its sync, UTC YYYY-MM-DDTHH:MM:SSZ")
    parser.add_argument("--sync-end", required=True, type=lambda v: utc(v, "--sync-end"), help="when the node reached the tip (its measure line), UTC YYYY-MM-DDTHH:MM:SSZ")
    args = parser.parse_args()
    try:
        data = json.loads(open(args.samples).read())
        kernel = open(args.kernel_log).read()
    except (OSError, ValueError) as e:
        fail([f"cannot read the inputs: {type(e).__name__}: {e}"])
    problems, summary = judge(data, kernel, args.mount, args.sync_start, args.sync_end)
    if problems:
        fail(problems)
    print(f"PASS S-1: {summary}. Still by hand: CPUCreditBalance above 0 at the end, the sync's time and bytes")


if __name__ == "__main__":
    main()
