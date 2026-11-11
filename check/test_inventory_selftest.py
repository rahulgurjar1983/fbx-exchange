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
"""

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
