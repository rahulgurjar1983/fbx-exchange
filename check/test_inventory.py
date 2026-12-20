import re
import sys
from pathlib import Path

ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
HEAD = re.compile(r"^\s+(Running|Doc-tests)\s+(.+?)\s*$")
UNIT = re.compile(r"^unittests (\S+) \(\S*/deps/(\w+?)-[0-9a-f]+\)$")
TARGET = re.compile(r"^(\S+) \(\S*/deps/\w+?-[0-9a-f]+\)$")
DOCS_DONE = re.compile(r"^all doctests ran in ")
CARGO_ERROR = re.compile(r"^error(\[E\d+\])?: ")
RUNNING = re.compile(r"^running \d+ tests?$")
RESULT = re.compile(r"^test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out")


def binary(kind, rest):
    if kind == "Doc-tests":
        return f"{rest}: doc-tests"
    unit = UNIT.match(rest)
    if unit:
        return f"{unit.group(2)}: {unit.group(1)}"
    target = TARGET.match(rest)
    return target.group(1) if target else rest


def inventory(text):
    rows, problems, current, doc, results, ran, running = [], [], None, False, 0, 0, False

    def close(closed=False):
        if current is None:
            return
        if not (doc and results):
            problems.append(f"{current} printed no test result")
        elif not closed and (results > 1 or ran):
            problems.append(f"{current} holds {results} test result(s) that ran {ran} doctest(s) without rustdoc's closing line: a doc-test section holds more than one result, or any result that ran a doctest, only when that line ends it, so a result in it may belong to a binary whose header is lost")

    for line in ANSI.sub("", text).splitlines():
        head = HEAD.match(line)
        if head:
            close()
            current, doc, results, ran, running = binary(head.group(1), head.group(2)), head.group(1) == "Doc-tests", 0, 0, False
            continue
        if CARGO_ERROR.match(line):
            problems.append(f"cargo reported an error, so a later result may belong to a binary whose header is lost: {line.strip()}")
            continue
        if RUNNING.match(line):
            if running:
                problems.append(f"{current or 'a log'} printed a second running line before a test result, so a result may belong to a binary whose header is lost")
            running = True
            continue
        if DOCS_DONE.match(line) and doc:
            close(closed=True)
            current, doc = None, False
            continue
        result = RESULT.match(line)
        if not result:
            continue
        if current is None:
            problems.append("a test result with no test binary before it")
            continue
        running = False
        results += 1
        name = current if results == 1 else f"{current} ({results})"
        status = result.group(1)
        passed, failed, ignored, _measured, filtered = (int(n) for n in result.groups()[1:])
        ran += passed + failed + ignored
        if status != "ok" or failed:
            problems.append(f"{name}: {failed} failed")
        if ignored:
            problems.append(f"{name}: {ignored} ignored")
        if filtered:
            problems.append(f"{name}: {filtered} filtered out")
        rows.append((name, passed))
        if not doc:
            current = None
    close()
    if not rows:
        problems.append("no test binary ran")
    return rows, problems


def main():
    if len(sys.argv) != 2:
        print("FAIL: usage: test_inventory.py <cargo test log>")
        return 2
    path = Path(sys.argv[1])
    try:
        text = path.read_text()
    except OSError as e:
        print(f"FAIL: the cargo test log cannot be read: {e}")
        return 2
    rows, problems = inventory(text)
    print("| Test binary | Passed |")
    print("| --- | --- |")
    for name, passed in rows:
        print(f"| {name} | {passed} |")
    print()
    for p in problems:
        print(f"FAIL: {p}")
    if problems:
        return 1
    print(f"PASS: {len(rows)} test binaries, {sum(p for _, p in rows)} tests, none failed, ignored or filtered out")
    return 0


if __name__ == "__main__":
    sys.exit(main())
