import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

OPEN, CLOSE = "[", "]"
PHRASES = ("skip ci", "ci skip", "no ci", "skip actions", "actions skip")
TAGS = [re.compile(re.escape(OPEN) + r"\s*" + re.escape(p).replace(r"\ ", r"\s+") + r"\s*" + re.escape(CLOSE), re.I) for p in PHRASES]
TRAILER = re.compile(r"^\s*skip-checks\s*:\s*true\s*$", re.I | re.M)
SEPARATOR = "\x1e"


def found_in(text):
    hits = [m.group(0) for tag in TAGS for m in [tag.search(text)] if m]
    hits += [m.group(0).strip() for m in [TRAILER.search(text)] if m]
    return hits


def problems(messages, title, body):
    found = []
    for number, message in enumerate(messages, 1):
        for hit in found_in(message):
            found.append(f"commit {number} holds {hit!r}")
    for what, text in (("title", title), ("body", body)):
        for hit in found_in(text):
            found.append(f"the pull request {what} holds {hit!r}")
    return found


def commit_messages(root, base, head):
    done = subprocess.run(
        ["git", "-C", str(root), "log", "--reverse", "--format=%B%x1e", f"{base}..{head}"],
        capture_output=True, text=True,
    )
    if done.returncode != 0:
        sys.exit(f"FAIL: git log {base}..{head} exited {done.returncode}: {done.stderr.strip()}")
    return [m.strip("\n") for m in done.stdout.split(SEPARATOR) if m.strip()]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("base")
    parser.add_argument("head")
    parser.add_argument("--root", default=str(Path(__file__).resolve().parent.parent))
    args = parser.parse_args()
    messages = commit_messages(args.root, args.base, args.head)
    found = problems(messages, os.environ.get("PR_TITLE", ""), os.environ.get("PR_BODY", ""))
    if found:
        print("FAIL: GitHub starts no workflow on main for a squash commit that holds a skip word, so main would go unchecked:")
        for line in found:
            print(f"  {line}")
        sys.exit(1)
    print(f"ok: {len(messages)} commit messages, the title and the body hold no GitHub skip word")


if __name__ == "__main__":
    main()
