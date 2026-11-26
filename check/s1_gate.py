import argparse
import json
import re
import sys
from datetime import datetime, timezone

INTERVAL_S = 5
GAP_S = 15
FLOOR_KIB = 300 * 1024
FULL_PERCENT = 60.0
OOM = re.compile(r"Out of memory|oom-kill|oom_reaper|invoked oom-killer")


def fail(problems):
    print(f"FAIL S-1: {'; '.join(problems)}")
    sys.exit(1)


def judge(data, kernel, mount):
    try:
        hosts = data["sysstat"]["hosts"]
        samples = hosts[0]["statistics"]
    except (KeyError, IndexError, TypeError):
        return ["the samples file is not sadf -j's JSON (sysstat.hosts[0].statistics)"], None
    if len(hosts) != 1:
        return [f"the samples file holds {len(hosts)} hosts, not one"], None
    if not samples:
        return ["no samples"], None
    problems, times, low, last_used = [], [], None, None
    for i, s in enumerate(samples):
        try:
            stamp = s["timestamp"]
            if stamp.get("utc") != 1:
                problems.append(f"sample {i} is not in UTC (sadf without -t prints UTC)")
                continue
            if stamp.get("interval") != INTERVAL_S:
                problems.append(f"sample {i} has interval {stamp.get('interval')} s, not sadc's {INTERVAL_S} s")
            times.append(datetime.strptime(f"{stamp['date']} {stamp['time']}", "%Y-%m-%d %H:%M:%S").replace(tzinfo=timezone.utc).timestamp())
            avail = s["memory"]["avail"]
            low = avail if low is None else min(low, avail)
            if avail < FLOOR_KIB:
                problems.append(f"sample {i} at {stamp['time']}Z has MemAvailable {avail} kB, under {FLOOR_KIB} kB (300 MiB)")
            if s["swap-pages"]["pswpin"] > 0:
                problems.append(f"sample {i} at {stamp['time']}Z has a swap-in ({s['swap-pages']['pswpin']} pages/s)")
            fs = [f for f in s.get("filesystems") or [] if f.get("mountpoint") == mount]
            if len(fs) != 1:
                problems.append(f"sample {i} at {stamp['time']}Z holds {len(fs)} entries for {mount}, not one")
            else:
                last_used = fs[0]["%fsused"]
        except (KeyError, TypeError, ValueError) as e:
            problems.append(f"sample {i} lacks a field: {type(e).__name__} {e} (memory.avail, swap-pages.pswpin, filesystems, timestamp)")
    gaps = [(b - a, a) for a, b in zip(times, times[1:]) if b - a > GAP_S or b <= a]
    for size, start in gaps[:3]:
        problems.append(f"a gap of {int(size)} s between samples from {datetime.fromtimestamp(start, timezone.utc):%H:%M:%S}Z, over {GAP_S} s")
    if last_used is not None and last_used > FULL_PERCENT:
        problems.append(f"{mount} is {last_used}% used in the last sample, over {FULL_PERCENT:g}%")
    for line in kernel.splitlines():
        if OOM.search(line):
            problems.append(f"the kernel log has an OOM line: {line.strip()[:160]}")
            break
    summary = None
    if times:
        summary = (f"{len(samples)} samples every {INTERVAL_S} s from {datetime.fromtimestamp(times[0], timezone.utc):%Y-%m-%dT%H:%M:%S}Z to "
                   f"{datetime.fromtimestamp(times[-1], timezone.utc):%Y-%m-%dT%H:%M:%S}Z, no gap over {GAP_S} s, MemAvailable at least {low} kB, no swap-in, "
                   f"{mount} {last_used}% used at the end, no OOM line in the kernel log")
    return problems, summary


def main():
    parser = argparse.ArgumentParser(description="S-1 (plan 1zb section 8): judge sysstat's 5 s samples (sadf -j ... -- -r -W -q ALL -F MOUNT) and the kernel log.")
    parser.add_argument("samples")
    parser.add_argument("kernel_log", help="journalctl -k -o short-iso over the same window")
    parser.add_argument("--mount", required=True, help="the node's data volume mount, /srv/bitcoin-testnet4")
    args = parser.parse_args()
    try:
        data = json.loads(open(args.samples).read())
        kernel = open(args.kernel_log).read()
    except (OSError, ValueError) as e:
        fail([f"cannot read the inputs: {type(e).__name__}: {e}"])
    problems, summary = judge(data, kernel, args.mount)
    if problems:
        fail(problems)
    print(f"PASS S-1: {summary}. Still by hand: CPUCreditBalance above 0 at the end, the sync's time and bytes")


if __name__ == "__main__":
    main()
