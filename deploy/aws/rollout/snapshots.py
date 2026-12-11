import re
import sys
from datetime import datetime, timezone
from pathlib import Path

BREACH = 46
STAMP = r"(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d{1,9}))?Z"
FAILED = re.compile(rf"^{STAMP} fbx-exchange: records snapshot failed: (.+)$")
WORKS = re.compile(rf"^{STAMP} fbx-exchange: records snapshot works again$")
NEWEST = re.compile(rf"^NEWEST_SNAPSHOT seq (\d+) time {STAMP} epoch (\d+)$", re.M)


def nanos(whole, fraction):
    at = datetime.strptime(whole, "%Y-%m-%dT%H:%M:%S").replace(tzinfo=timezone.utc)
    return int(at.timestamp()) * 1_000_000_000 + int((fraction or "").ljust(9, "0"))


def judge(evidence, before_epoch):
    if "SNAPSHOT_LOG_LINES:\n" not in evidence:
        return 1, ["the evidence has no SNAPSHOT_LOG_LINES section"]
    section = evidence.split("SNAPSHOT_LOG_LINES:\n", 1)[1].split("\nEXCH_LOG_LINES", 1)[0]
    lines = [l for l in section.splitlines() if l.strip()]
    if not any("snapshot failed" in l.lower() for l in lines):
        return 0, ["PASS no records snapshot failed since the exchange started"]
    status = []
    for line in lines:
        failed, works = FAILED.match(line), WORKS.match(line)
        if failed:
            status.append(("failed", nanos(failed.group(1), failed.group(2)), line))
        elif works:
            status.append(("works", nanos(works.group(1), works.group(2)), line))
        elif "snapshot failed" in line.lower():
            return 1, [f"FAIL a failed snapshot line that is not the exchange's form: {line[:300]}"]
    failures = [s for s in status if s[0] == "failed"]
    last_failed = failures[-1]
    if status[-1][0] != "works" or status[-1][1] < last_failed[1]:
        return 1, [f"FAIL the last records snapshot failure has no works again after it: {last_failed[2][:300]}"]
    newest = NEWEST.search(evidence)
    if newest is None:
        return 1, ["FAIL the evidence names no newest snapshot"]
    newest_at, epoch = nanos(newest.group(2), newest.group(3)), int(newest.group(4))
    newest_text = f"{newest.group(2)}.{newest.group(3) or '0'}Z"
    if newest_at <= last_failed[1]:
        return 1, [f"FAIL the newest snapshot ({newest_text}) is not after the last failure ({last_failed[2][:40]})"]
    if epoch <= before_epoch:
        return 1, [f"FAIL the newest snapshot is from epoch {epoch}, not from the new process (after epoch {before_epoch})"]
    words = [f"BREACH records snapshot: {len(failures)} failure line(s) since the start, each followed by works again; "
             f"newest snapshot seq {newest.group(1)} at {newest_text} epoch {epoch}, after the last failure"]
    words += [f"BREACH {s[2]}" for s in status]
    words.append(f"FIELDS {len(failures)} {failures[0][2].split()[0]} {last_failed[2].split()[0]} {status[-1][2].split()[0]} {newest_text} {epoch}")
    return BREACH, words


def main():
    if len(sys.argv) != 3 or not sys.argv[2].isdigit():
        sys.exit("usage: snapshots.py <snapshots evidence> <lease epoch before W8>")
    try:
        evidence = Path(sys.argv[1]).read_text()
    except OSError as e:
        sys.exit(f"FAIL: the evidence is unreadable: {e}")
    code, words = judge(evidence, int(sys.argv[2]))
    print("\n".join(words))
    sys.exit(code)


if __name__ == "__main__":
    main()
