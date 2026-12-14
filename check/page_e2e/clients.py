import math
import re
import time

CATCHING_UP = ("opening", "resuming", "records_unavailable")


def budget_seconds(text, name):
    found = re.findall(rf"^pub const {name}: Duration = ms\(([0-9_]+)\);$", text, re.M)
    if len(found) != 1:
        raise ValueError(f"crates/fbx-budget/src/lib.rs defines {name} as ms(...) {len(found)} times, not once")
    return int(found[0].replace("_", "")) / 1000


def tries(text):
    return math.ceil(budget_seconds(text, "RETRY_AFTER_HELD") / budget_seconds(text, "RETRY_AFTER"))


def retryable(status, answer):
    if status == 429:
        return True
    return status == 503 and isinstance(answer, dict) and answer.get("code") in CATCHING_UP


def wait_s(headers, default):
    given = {k.lower(): v for k, v in (headers or {}).items()}.get("retry-after", "")
    return float(given) if str(given).isdigit() else default


def until_answered(ask, tries, wait):
    status, answer, headers = ask()
    for _ in range(tries - 1):
        if not retryable(status, answer):
            break
        time.sleep(wait_s(headers, wait))
        status, answer, headers = ask()
    return status, answer, headers


def old_session_order_problems(posts, cleared):
    problems = []
    for p in posts:
        if p["sent"] < cleared or p["act"] != "passed":
            continue
        if p["outcome"] not in (401, "failed", None):
            problems.append(f"an order post of the old session sent {p['sent'] - cleared:.3f} s after the change was answered {p['outcome']}, not 401 or never completed")
    return problems


def transient(status):
    return status == 429 or status >= 500


def other_session_reads_problem(reads, submitted, accepted):
    ordered = sorted(reads)
    statuses = [status for _, status in ordered]
    if 401 not in statuses:
        return f"the other signed-in page's reads after the password change was sent answered {statuses}, never 401"
    first = statuses.index(401)
    for at, status in ordered[:first]:
        if at >= submitted and status != 200 and not transient(status):
            return f"the other signed-in page answered {status} before its first 401 after the password change was sent: {statuses}"
    for status in statuses[first:]:
        if status != 401:
            return f"the other signed-in page answered {status} after its first 401: {statuses}"
    for at, status in ordered:
        if at >= accepted and status != 401:
            return f"the other signed-in page's read that began after Kratos answered the change answered {status}, not 401: {statuses}"
    return None
