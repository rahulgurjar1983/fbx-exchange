import os
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import skip_words

HERE = Path(__file__).resolve().parent
OPEN, CLOSE = "[", "]"
PHRASES = ["skip ci", "ci skip", "no ci", "skip actions", "actions skip"]
TRAILER = "skip-checks" + ": " + "true"


def tag(phrase):
    return OPEN + phrase + CLOSE


def git(root, *args):
    subprocess.run(["git", "-C", str(root), "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args], check=True, capture_output=True)


def head(root):
    return subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()


def cli(root, base, tip, title="", body=""):
    env = {**os.environ, "PR_TITLE": title, "PR_BODY": body}
    return subprocess.run([sys.executable, "-I", str(HERE / "skip_words.py"), base, tip, "--root", str(root)], capture_output=True, text=True, env=env)


def main():
    fails = 0
    clean = ["fix: a plain change\n\nCo-Authored-By: someone"]
    if skip_words.problems(clean, "a title", "a body"):
        fails += 1
        print("FAIL a clean pull request is refused")
    for phrase in PHRASES:
        for what, found in (
            ("a commit subject", skip_words.problems([f"change {tag(phrase)}"], "t", "b")),
            ("a commit body", skip_words.problems([f"subject\n\nlater text {tag(phrase)}\nmore"], "t", "b")),
            ("the title", skip_words.problems(clean, f"{tag(phrase)} change", "b")),
            ("the body", skip_words.problems(clean, "t", f"text\n{tag(phrase)}")),
            ("an upper case tag", skip_words.problems([f"x {tag(phrase.upper())}"], "t", "b")),
        ):
            if not found:
                fails += 1
                print(f"FAIL {tag(phrase)} in {what} is not refused")
    for what, found in (
        ("a trailer in a commit", skip_words.problems([f"subject\n\n{TRAILER}"], "t", "b")),
        ("an upper case trailer", skip_words.problems([f"subject\n\n{TRAILER.upper()}"], "t", "b")),
        ("a trailer in the body", skip_words.problems(clean, "t", f"x\n{TRAILER}")),
    ):
        if not found:
            fails += 1
            print(f"FAIL {what} is not refused")
    for text in ("skip ci without brackets", "the word skip-checks: false", "[skip] [ci]", "[skip-ci]"):
        if skip_words.problems([text], text, text):
            fails += 1
            print(f"FAIL {text!r} is refused but is not a GitHub skip word")
    one = skip_words.problems(["a", f"b {tag(PHRASES[0])}", f"c {tag(PHRASES[1])}"], "t", "b")
    if len(one) != 2 or "commit 2" not in one[0]:
        fails += 1
        print(f"FAIL the commit that holds a skip word is not named: {one}")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        git(root, "init", "-q")
        git(root, "commit", "-q", "--allow-empty", "-m", "base")
        base = head(root)
        git(root, "commit", "-q", "--allow-empty", "-m", "first change")
        git(root, "commit", "-q", "--allow-empty", "-m", "second change\n\nbody text")
        tip = head(root)
        ok = cli(root, base, tip, "title", "body")
        if ok.returncode != 0:
            fails += 1
            print(f"FAIL a clean branch is refused: {ok.stdout}{ok.stderr}")
        titled = cli(root, base, tip, f"x {tag(PHRASES[2])}", "body")
        if titled.returncode == 0:
            fails += 1
            print("FAIL a title with a skip word passes the command")
        git(root, "commit", "-q", "--allow-empty", "-m", f"third change {tag(PHRASES[0])}")
        bad = cli(root, base, head(root), "title", "body")
        if bad.returncode == 0 or "commit 3" not in bad.stdout + bad.stderr:
            fails += 1
            print(f"FAIL a commit with a skip word passes the command: {bad.stdout}{bad.stderr}")
        git(root, "commit", "-q", "--allow-empty", "-m", "fourth change")
        later = cli(root, base, head(root), "title", "body")
        if later.returncode == 0:
            fails += 1
            print("FAIL the skip word in an earlier commit is forgotten after a later commit")
        missing = cli(root, "0" * 40, tip, "title", "body")
        if missing.returncode == 0:
            fails += 1
            print("FAIL an unknown base commit passes the command")
    if fails:
        sys.exit(1)
    print("skip_words selftest passed")


main()
