import collections
import os
import re
import shutil
import subprocess
import sys

AUTH = re.compile(r"^\S+ \S+ \S+ \[(\d+)\] .*connection authorized: user=(\S+) database=(.*?)(?: application_name=.*)?$")
GONE = re.compile(r"^\S+ \S+ \S+ \[(\d+)\] .*disconnection: ")
READY = "database system is ready to accept connections"
SLOTS = re.compile(r" FATAL:  (remaining connection slots are reserved|sorry, too many clients already)")
TAG = re.compile(r"[0-9a-f]{16}")
ROOT_PER_TEST = 2


def fail(why):
    print(f"FAIL: {why}")
    sys.exit(1)


def show(container, setting):
    out = subprocess.run(
        ["docker", "exec", container, "psql", "-U", "postgres", "-tAc", f"SHOW {setting}"],
        capture_output=True,
        text=True,
        check=False,
    )
    if out.returncode != 0:
        fail(f"could not read {setting} from {container}: {out.stderr.strip()}")
    return out.stdout.strip()


def main():
    if len(sys.argv) != 2:
        fail("usage: test_db_connections.py <the test PostgreSQL container>")
    if shutil.which("docker") is None:
        fail("docker is required")
    container = sys.argv[1]
    for setting in ("log_connections", "log_disconnections"):
        if show(container, setting) != "on":
            fail(f"{setting} is not on, so the server log cannot show each test's connections")
    tests_at_once = int(os.environ.get("RUST_TEST_THREADS") or os.cpu_count() or 0)
    if tests_at_once < 1:
        fail("could not tell how many tests run at once")
    max_connections = int(show(container, "max_connections"))
    reserved = int(show(container, "superuser_reserved_connections")) + int(show(container, "reserved_connections"))
    usable = max_connections - reserved
    per_test = usable // tests_at_once - ROOT_PER_TEST
    logs = subprocess.run(["docker", "logs", container], capture_output=True, text=True, check=False)
    if logs.returncode != 0:
        fail(f"could not read the log of {container}: {logs.stderr.strip()}")
    lines = (logs.stdout + logs.stderr).splitlines()
    if not any(READY in line for line in lines):
        fail(f"the log of {container} does not reach back to the server's start")
    live = {}
    now = collections.Counter()
    peak = collections.Counter()
    opened = 0
    refused = sum(1 for line in lines if SLOTS.search(line))
    most = 0
    for line in lines:
        m = AUTH.match(line)
        if m:
            opened += 1
            database = m.group(3)
            tag = TAG.search(database)
            group = tag.group(0) if tag else database
            live[m.group(1)] = group
            now[group] += 1
            peak[group] = max(peak[group], now[group])
            most = max(most, len(live))
            continue
        m = GONE.match(line)
        if m and m.group(1) in live:
            now[live.pop(m.group(1))] -= 1
    if opened == 0:
        fail(f"the log of {container} shows no connection")
    if refused:
        fail(f"the server refused {refused} connection(s) for want of a slot")
    root = peak.pop("postgres", 0)
    over = sorted(((n, g) for g, n in peak.items() if n > per_test), reverse=True)
    if over:
        fail(
            f"{len(over)} test database(s) held more than {per_test} connections at once, the most "
            f"({max_connections} - {reserved} reserved) / {tests_at_once} tests at once - {ROOT_PER_TEST} root "
            f"leaves each: {over[:10]}"
        )
    if root > ROOT_PER_TEST * tests_at_once:
        fail(f"{root} connections to the postgres database at once, more than {ROOT_PER_TEST} per test ({tests_at_once} at once)")
    if most > usable - per_test:
        fail(f"{most} connections at once left fewer than one test's {per_test} of the {usable} usable slots spare")
    print(
        f"PASS: {opened} connections; the busiest of {len(peak)} test databases held {max(peak.values(), default=0)} "
        f"at once, within {per_test} each; the postgres database held {root}, within {ROOT_PER_TEST * tests_at_once}; "
        f"{most} at once in all, within {usable - per_test}"
    )


main()
