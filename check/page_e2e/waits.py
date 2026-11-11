SHOWN_REQUESTS = 12
SHOWN_CONSOLE = 10


def line(r, now):
    sent = f"{r['method']} {r['path']} sent {now - r['at']:.1f} s ago"
    if r["error"] is not None:
        return f"{sent}: failed after {r['done'] - r['at']:.1f} s: {r['error']}"
    if r["status"] is None:
        return f"{sent}: no answer"
    return f"{sent}: {r['status']} after {r['done'] - r['at']:.1f} s"


def describe(records, now, status, holds, console):
    lines = []
    if not records:
        lines.append("no request recorded")
    latest = records[-SHOWN_REQUESTS:]
    stuck = [r for r in records if (r["status"] is None or r["error"] is not None) and r not in latest]
    lines.extend(f"unanswered or failed: {line(r, now)}" for r in stuck[-SHOWN_REQUESTS:])
    lines.extend(line(r, now) for r in latest)
    lines.append(f"status line: {status}")
    lines.append("fetch hook: " + " ".join(f"{k}={v}" for k, v in holds.items()))
    lines.extend(f"console: {c}" for c in console[-SHOWN_CONSOLE:])
    return lines
