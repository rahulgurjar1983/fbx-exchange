import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHECK = HERE / "test_inventory.py"

OK = """   Compiling fbx-core v0.1.0
     Running unittests src/lib.rs (target/debug/deps/fbx_core-0123456789abcdef)

running 3 tests
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

     Running tests/engine.rs (target/debug/deps/engine-0123456789abcdef)

running 40 tests
test result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s

     Running unittests src/main.rs (target/debug/deps/fbx_exchange-0123456789abcdef)

running 0 tests
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests fbx_core

running 2 tests
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.30s

all doctests ran in 0.42s; merged doctests compilation took 0.41s
"""

DOCS = """   Doc-tests fbx_io

running 1 test
test crates/fbx-io/src/db.rs - db::JournalDb::segment (line 972) ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


running 1 test
test crates/fbx-io/src/db.rs - db::JournalDb::segment (line 962) - compile fail ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.17s

all doctests ran in 1.36s; merged doctests compilation took 1.16s
"""
WITH_STANDALONE = OK + DOCS
STRAY = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"

LOST_HEADER = """   Doc-tests foo

running 1 test

running 2 tests
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

all doctests ran in 0.10s; merged doctests compilation took 0.09s
"""
SINGLE = """   Doc-tests foo

running 1 test
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"""
SINGLE_CLOSED = SINGLE + "\nall doctests ran in 0.10s; merged doctests compilation took 0.09s\n"
ZERO_DOCS = """   Doc-tests fbx_api

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"""
ZERO_TWICE = ZERO_DOCS + "\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
UNCLOSED = """   Doc-tests foo

running 1 test
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

running 2 tests
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"""
CLOSED = UNCLOSED + "all doctests ran in 0.10s; merged doctests compilation took 0.09s\n"
NEXT = """     Running tests/after.rs (target/debug/deps/after-0123456789abcdef)

running 1 test
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
"""
THIRD = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"

ESC = "\x1b"
COLOURED = OK.replace("     Running", f"{ESC}[1m{ESC}[92m     Running{ESC}[0m").replace("   Doc-tests", f"{ESC}[1m{ESC}[92m   Doc-tests{ESC}[0m").replace("test result: ok.", f"test result: {ESC}[32mok{ESC}[0m.")

BROKEN = {
    "a coloured log whose binary crashed": (COLOURED.replace("running 40 tests\ntest result: \x1b[32mok\x1b[0m. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s\n", "running 40 tests\n"), "no test result"),
    "a failed test": (OK.replace("test result: ok. 40 passed; 0 failed", "test result: FAILED. 39 passed; 1 failed"), "failed"),
    "an ignored test": (OK.replace("40 passed; 0 failed; 0 ignored", "39 passed; 0 failed; 1 ignored"), "ignored"),
    "a filtered test": (OK.replace("3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out", "2 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out"), "filtered"),
    "a binary with no result": (OK.replace("running 40 tests\ntest result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s\n", "running 40 tests\n"), "no test result"),
    "a log with no binary": ("   Compiling fbx-core v0.1.0\nerror: could not compile `fbx-core`\n", "no test binary"),
    "a log whose last binary stops early": (OK.rsplit("test result", 1)[0], "no test result"),
    "a standalone doc-test that failed": (WITH_STANDALONE.replace("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.17s", "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.17s"), "failed"),
    "a result after the doc-tests ended": (WITH_STANDALONE + STRAY, "no test binary before it"),
    "a second result after a binary's own": (OK.replace("finished in 0.20s\n", "finished in 0.20s\n" + STRAY, 1), "no test binary before it"),
    "a doc-test section whose second result has no closing line (the lost-header excerpt)": (OK + UNCLOSED, "without rustdoc's closing line"),
    "a doc-test section with two results, then another binary and no closing line": (OK + UNCLOSED + NEXT, "without rustdoc's closing line"),
    "a log that ends inside a doc-test section holding three results": (OK + UNCLOSED + THIRD, "without rustdoc's closing line"),
    "a doc-test section whose result follows a second running line (the lost-header excerpt)": (OK + LOST_HEADER, "second running line"),
    "a single-result doc-test section with no closing line, then another binary": (OK + SINGLE + NEXT, "without rustdoc's closing line"),
    "a log that ends inside a single-result doc-test section": (OK + SINGLE, "without rustdoc's closing line"),
    "two running lines with no result between in an ordinary binary": (OK.replace("running 40 tests\n", "running 40 tests\nrunning 3 tests\n", 1), "second running line"),
    "a zero-doctest section holding a second result with no closing line (a lost zero-test header)": (OK + ZERO_TWICE + NEXT, "without rustdoc's closing line"),
    "a log that ends inside a zero-doctest section holding two results": (OK + ZERO_TWICE, "without rustdoc's closing line"),
    "a doc-test header with nothing after it": (OK + "   Doc-tests foo\n", "no test result"),
    "a crashed binary whose next header is lost": (OK + "     Running unittests src/lib.rs (target/debug/deps/alpha-0123456789abcdef)\nerror: test failed, to rerun pass `--lib`\n\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n", "cargo reported an error"),
    "a doc-test section that ends with no result": (OK + "   Doc-tests fbx_io\n\nrunning 1 test\nall doctests ran in 1.36s; merged doctests compilation took 1.16s\n", "no test result"),
}


def run(text):
    with tempfile.NamedTemporaryFile("w", suffix=".log", delete=False) as f:
        f.write(text)
    return subprocess.run([sys.executable, "-I", str(CHECK), f.name], capture_output=True, text=True)


def main():
    fails = []
    r = run(OK)
    if r.returncode != 0:
        fails.append(f"a clean log is refused: {r.stdout}{r.stderr}")
    for want in ["| fbx_core: src/lib.rs | 3 |", "| tests/engine.rs | 40 |", "| fbx_exchange: src/main.rs | 0 |", "| fbx_core: doc-tests | 2 |", "PASS: 4 test binaries, 45 tests"]:
        if want not in r.stdout:
            fails.append(f"a clean log's report lacks {want!r}: {r.stdout}")
    r = run(WITH_STANDALONE)
    if r.returncode != 0:
        fails.append(f"a log whose doc-tests ran merged and standalone is refused: {r.stdout}{r.stderr}")
    for want in ["| fbx_io: doc-tests | 1 |", "| fbx_io: doc-tests (2) | 1 |", "PASS: 6 test binaries, 47 tests"]:
        if want not in r.stdout:
            fails.append(f"a log with standalone doc-tests lacks {want!r}: {r.stdout}")
    r = run(OK + SINGLE_CLOSED + ZERO_DOCS + NEXT)
    if r.returncode != 0 or "| foo: doc-tests | 1 |" not in r.stdout or "| fbx_api: doc-tests | 0 |" not in r.stdout:
        fails.append(f"a closed single-result doc-test section and an unclosed zero-doctest one are refused: {r.stdout}{r.stderr}")
    r = run(OK + ZERO_DOCS)
    if r.returncode != 0 or "| fbx_api: doc-tests | 0 |" not in r.stdout:
        fails.append(f"a log that ends with an unclosed zero-doctest section is refused: {r.stdout}{r.stderr}")
    r = run(OK + CLOSED + NEXT)
    if r.returncode != 0 or "| foo: doc-tests (2) | 2 |" not in r.stdout:
        fails.append(f"a closed doc-test section with two results is refused: {r.stdout}{r.stderr}")
    r = run(COLOURED)
    if r.returncode != 0 or "PASS: 4 test binaries, 45 tests" not in r.stdout:
        fails.append(f"a clean coloured log is refused: {r.stdout}{r.stderr}")
    for name, (text, fragment) in BROKEN.items():
        r = run(text)
        if r.returncode == 0:
            fails.append(f"{name} is taken")
        elif fragment not in r.stdout + r.stderr:
            fails.append(f"{name} is refused, but not for {fragment!r}: {r.stdout}{r.stderr}")
    r = subprocess.run([sys.executable, "-I", str(CHECK), str(HERE / "no-such.log")], capture_output=True, text=True)
    if r.returncode == 0:
        fails.append("a missing log is taken")
    for f in fails:
        print(f"FAIL: {f}")
    if fails:
        return 1
    print(f"PASS: the test inventory takes a clean log and refuses {len(BROKEN) + 1} broken ones")
    return 0


if __name__ == "__main__":
    sys.exit(main())
