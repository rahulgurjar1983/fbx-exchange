import re

SHOWN_REQUESTS = 12
SHOWN_CONSOLE = 10
TOKEN = re.compile(r"[A-Za-z0-9_\-+=]{20,}")
FUNDS_FRESH = re.compile(r"^Funds last updated (\d\d):(\d\d):(\d\d) UTC; retrying\.$")
DAY_S = 86400


def updated_at(text):
    match = FUNDS_FRESH.match(text.strip())
    if not match:
        raise ValueError(f"not a Funds freshness line: {text!r}")
    hours, minutes, seconds = (int(part) for part in match.groups())
    return hours * 3600 + minutes * 60 + seconds


def since_updated(text, now):
    return (now - updated_at(text)) % DAY_S


def redact(text):
    return TOKEN.sub("[redacted]", text)


def line(r, now):
    sent = f"{r['method']} {redact(r['path'].split('?', 1)[0])} sent {now - r['at']:.1f} s ago"
    if r["error"] is not None:
        return f"{sent}: failed after {r['done'] - r['at']:.1f} s: {redact(r['error'])}"
    if r["status"] is None:
        return f"{sent}: no answer"
    if r["finished"] is None:
        return f"{sent}: {r['status']} headers after {r['done'] - r['at']:.1f} s, body not finished"
    return f"{sent}: {r['status']} after {r['finished'] - r['at']:.1f} s"


def unfinished(r):
    return r["error"] is not None or r["finished"] is None


def describe(records, now, status, holds, console):
    lines = []
    if not records:
        lines.append("no request recorded")
    latest = records[-SHOWN_REQUESTS:]
    stuck = [r for r in records if unfinished(r) and r not in latest]
    lines.extend(f"unanswered or failed: {line(r, now)}" for r in stuck)
    lines.extend(line(r, now) for r in latest)
    lines.append(f"status line: {redact(status)}")
    lines.append("fetch hook: " + " ".join(f"{k}={v}" for k, v in holds.items()))
    lines.extend(f"console: {redact(c)}" for c in console[-SHOWN_CONSOLE:])
    return lines
