import re
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
BUILT_IN = {"root", "nobody", "nogroup", "daemon"}


def made(play_dir):
    users, groups = {}, {}
    for path in sorted(play_dir.glob("*.yml")):
        tasks = yaml.safe_load(path.read_text())
        stack = list(tasks) if isinstance(tasks, list) else []
        while stack:
            item = stack.pop()
            if not isinstance(item, dict):
                continue
            stack.extend(item.get("tasks", []) + item.get("block", []))
            for module, table, key in (("ansible.builtin.user", users, "uid"), ("ansible.builtin.group", groups, "gid")):
                body = item.get(module)
                if isinstance(body, dict) and "name" in body:
                    table[str(body["name"])] = str(body.get(key, ""))
    return users, groups


def problems(unit_dir, play_dir):
    users, groups = made(play_dir)
    found = []
    for unit in sorted(unit_dir.glob("*.service")):
        for key, table in (("User", users), ("Group", groups)):
            for value in re.findall(rf"(?m)^{key}=(\S+)$", unit.read_text()):
                if value in BUILT_IN or value in table:
                    continue
                found.append(f"{unit.name} runs as {key}={value}, which no task of the play creates (a host without it fails the unit with status 217/USER)")
    return found


def main():
    found = problems(AWS, AWS / "ansible")
    if found:
        sys.exit("FAIL: " + "; ".join(found))
    print("PASS: every user and group a pilot unit runs as is root, a built-in one, or created by the play")


def selftest():
    import tempfile
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "ansible").mkdir()
        (tmp / "ansible" / "p.yml").write_text("- hosts: all\n  tasks:\n    - name: u\n      ansible.builtin.user:\n        name: made\n        uid: 7\n")
        (tmp / "a.service").write_text("[Service]\nUser=65532\nGroup=root\n")
        got = problems(tmp, tmp / "ansible")
        assert got == ["a.service runs as User=65532, which no task of the play creates (a host without it fails the unit with status 217/USER)"], got
        (tmp / "a.service").write_text("[Service]\nUser=made\n")
        assert problems(tmp, tmp / "ansible") == []
    print("PASS: a unit user the play does not create is refused, one it creates is accepted")


if __name__ == "__main__":
    selftest()
    main()
