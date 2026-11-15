import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
PAGE = ROOT / "deploy" / "aws" / "try"
TASKS = ROOT / "deploy" / "aws" / "ansible" / "try-page.yml"
STALE = "old-page.js"


def fail(message):
    sys.exit(f"FAIL: {message}")


def held(directory):
    return {p.name: p.read_bytes() for p in directory.iterdir()}


def play(tmp, page_dir):
    book = tmp / "play.yml"
    book.write_text(json.dumps([{
        "name": "The key page's tasks alone",
        "hosts": "localhost",
        "connection": "local",
        "gather_facts": False,
        "vars": {"aws": str(ROOT / "deploy" / "aws"), "page_dir": str(page_dir), "ansible_python_interpreter": sys.executable},
        "tasks": [{"name": "The key page (spec 1q)", "ansible.builtin.include_tasks": str(TASKS)}],
    }]))
    env = {**os.environ, "LC_ALL": "C.UTF-8", "ANSIBLE_LOCAL_TEMP": str(tmp / "ansible-local"), "ANSIBLE_REMOTE_TEMP": str(tmp / "ansible-remote"),
           "ANSIBLE_NOCOLOR": "1", "ANSIBLE_RETRY_FILES_ENABLED": "0"}
    r = subprocess.run(["ansible-playbook", "-i", "localhost,", str(book)], capture_output=True, text=True, env=env, timeout=600, check=False)
    if r.returncode != 0:
        fail(f"ansible-playbook exited {r.returncode}: {(r.stdout + r.stderr)[-3000:]}")
    return r.stdout


def main():
    if shutil.which("ansible-playbook") is None:
        fail("ansible-playbook is required")
    want = held(PAGE)
    with tempfile.TemporaryDirectory() as t:
        tmp = pathlib.Path(t)
        page_dir = tmp / "try"
        page_dir.mkdir()
        (page_dir / STALE).write_text("stale")
        (page_dir / "try.js").write_text("an older try.js")
        play(tmp, page_dir)
        got = held(page_dir)
        if got != want:
            fail(f"after the play the directory holds {sorted(got)}, not deploy/aws/try's {sorted(want)} byte for byte")
        again = play(tmp, page_dir)
        if "changed=0" not in again:
            fail(f"a second run of the play changed something: {again[-1500:]}")
        if held(page_dir) != want:
            fail("a second run of the play left the directory different from deploy/aws/try")
    print(f"PASS: the play's key-page tasks turn a directory with a stale file and an old try.js into deploy/aws/try's {len(want)} files byte for byte, and a second run changes nothing")


if __name__ == "__main__":
    main()
