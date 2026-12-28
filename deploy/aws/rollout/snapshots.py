import re
import sys
from datetime import datetime, timezone
from pathlib import Path

BREACH = 46
STANDING = 75
STAMP = r"(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d{1,9}))?Z"
FAILED = re.compile(rf"^{STAMP} fbx-exchange: records snapshot failed: (.+)$")
WORKS = re.compile(rf"^{STAMP} fbx-exchange: records snapshot works again$")
NEWEST = re.compile(rf"^NEWEST_SNAPSHOT seq (\d+) time {STAMP} epoch (\d+)$")
TAKEN = re.compile(rf"^T {STAMP}$")
EXCH = re.compile(r"^EXCH started=\S+ restarts=(\d+)$")
COUNT = re.compile(r"^EXCH_LOG_LINES \d+$")


def snapshot_failed(line):
    return "snapshot failed" in line.lower()


def parts(evidence):
    lines = evidence.splitlines()
    if "SNAPSHOT_LOG_LINES:" not in lines:
        return None
    start = lines.index("SNAPSHOT_LOG_LINES:")
    ends = [i for i, l in enumerate(lines) if i > start and COUNT.match(l)]
    if not ends or lines[ends[-1] + 1:] != ["DONE"]:
        return None
    return lines[:start], lines[start + 1:ends[-1]]


def header(evidence):
    found = parts(evidence)
    return found[0] if found else []


def nanos(whole, fraction):
    at = datetime.strptime(whole, "%Y-%m-%dT%H:%M:%S").replace(tzinfo=timezone.utc)
    return int(at.timestamp()) * 1_000_000_000 + int((fraction or "").ljust(9, "0"))


def judge(evidence, before_epoch):
    found = parts(evidence)
    if found is None:
        return 1, ["FAIL the evidence has no SNAPSHOT_LOG_LINES section ended by EXCH_LOG_LINES and DONE"]
    head, section = found
    restarts = [m.group(1) for m in map(EXCH.match, head) if m]
    if restarts != ["0"]:
        return 1, [f"FAIL the evidence's EXCH line gives restarts {restarts or 'none'}, not one line with 0"]
    lines = [l for l in section if l.strip()]
    if not any(map(snapshot_failed, lines)):
        return 0, ["PASS no records snapshot failed since the exchange started"]
    status = []
    for line in lines:
        failed, works = FAILED.match(line), WORKS.match(line)
        if failed:
            status.append(("failed", nanos(failed.group(1), failed.group(2)), line))
        elif works:
            status.append(("works", nanos(works.group(1), works.group(2)), line))
        elif snapshot_failed(line):
            return 1, [f"FAIL a failed snapshot line that is not the exchange's form: {line[:300]}"]
    if any(later[1] < earlier[1] for earlier, later in zip(status, status[1:])):
        return 1, ["FAIL the snapshot status lines are not in time order"]
    failures = [s for s in status if s[0] == "failed"]
    last_failed = failures[-1]
    since = next(s for i, s in enumerate(status) if s[0] == "failed" and not any(a[0] == "works" and b[0] == "failed" for a, b in zip(status[i:], status[i + 1:])))
    taken = [nanos(*m.groups()) for m in map(TAKEN.match, head) if m]
    if len(taken) != 1:
        return 1, ["FAIL the evidence does not say once when it was taken"]
    standing = f"STANDING {(taken[0] - since[1]) // 1_000_000_000}"
    if status[-1][0] != "works" or status[-1][1] < last_failed[1]:
        return STANDING, [f"FAIL the last records snapshot failure has no works again after it: {last_failed[2][:300]}", standing]
    newest = [m for m in map(NEWEST.match, head) if m]
    if len(newest) != 1:
        return 1, ["FAIL the evidence does not name one newest snapshot before its log lines"]
    newest = newest[0]
    newest_at, epoch = nanos(newest.group(2), newest.group(3)), int(newest.group(4))
    newest_text = f"{newest.group(2)}.{newest.group(3) or '0'}Z"
    if newest_at <= last_failed[1]:
        return STANDING, [f"FAIL the newest snapshot ({newest_text}) is not after the last failure ({last_failed[2][:40]})", standing]
    if epoch <= before_epoch:
        return 1, [f"FAIL the newest snapshot is from epoch {epoch}, not from the new process (after epoch {before_epoch})"]
    words = [f"BREACH records snapshot: {len(failures)} failure line(s) since the start, each followed by works again; "
             f"newest snapshot seq {newest.group(1)} at {newest_text} epoch {epoch}, after the last failure"]
    words += [f"BREACH {s[2]}" for s in status]
    words.append(f"FIELDS {len(failures)} {failures[0][2].split()[0]} {last_failed[2].split()[0]} {status[-1][2].split()[0]} {newest_text} {epoch}")
    return BREACH, words


def main():
    if len(sys.argv) == 3 and sys.argv[2] == "header":
        print("\n".join(header(Path(sys.argv[1]).read_text())))
        return
    if len(sys.argv) != 3 or not sys.argv[2].isdigit():
        sys.exit("usage: snapshots.py <snapshots evidence> <lease epoch before W8> | header")
    try:
        evidence = Path(sys.argv[1]).read_text()
    except OSError as e:
        sys.exit(f"FAIL: the evidence is unreadable: {e}")
    code, words = judge(evidence, int(sys.argv[2]))
    print("\n".join(words))
    sys.exit(code)


if __name__ == "__main__":
    main()
