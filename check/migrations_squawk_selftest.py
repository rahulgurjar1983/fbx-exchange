import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import migrations_squawk as m

PLANTS = {
    "an index built without CONCURRENTLY on an existing table": (
        "CREATE INDEX api_key_note ON public.api_key (note);\n",
        "require-concurrent-index-creation",
    ),
    "a NOT NULL column with no default on an existing table": (
        "ALTER TABLE public.api_key ADD COLUMN note text NOT NULL;\n",
        "adding-required-field",
    ),
}
PLANT_FILE = "crates/fbx-api/migrations/V900__planted.sql"


def tree(tmp, plant=None, drop=None):
    root = Path(tmp) / "repo"
    for d in m.DIRS:
        shutil.copytree(m.ROOT / d, root / d)
    if drop:
        (root / drop).unlink()
    if plant:
        (root / PLANT_FILE).write_text(plant, encoding="utf-8")
    return root


def main():
    fails = []
    binary = os.environ.get("SQUAWK_BIN", "")
    if not binary:
        print("FAIL: SQUAWK_BIN is not set")
        return 1
    problems, linted = m.check(m.ROOT, binary)
    if problems or linted < 1:
        fails.append(f"the repo as it is: {problems}, {linted} linted")
    with tempfile.TemporaryDirectory() as tmp:
        for name, (sql, rule) in PLANTS.items():
            problems, _ = m.check(tree(f"{tmp}/{abs(hash(name))}", plant=sql), binary)
            if not any("V900__planted.sql" in p and rule in p for p in problems):
                fails.append(f"planted {name} did not turn the check red on {rule}: {problems}")
        problems, linted = m.check(tree(f"{tmp}/clean"), binary)
        if problems:
            fails.append(f"with the plant removed the check is still red: {problems}")
        stale = next(iter(m.BASELINE))
        problems, _ = m.check(tree(f"{tmp}/stale", drop=stale), binary)
        if not any(stale in p and "no longer" in p for p in problems):
            fails.append(f"a baseline entry whose file is gone was not named: {problems}")
        problems, _ = m.check(m.ROOT, f"{tmp}/no-such-squawk")
        if not problems:
            fails.append("a missing binary did not turn the check red")
        run = subprocess.run(
            [sys.executable, "-I", str(Path(__file__).resolve().parent / "migrations_squawk.py")],
            env={"PATH": os.environ["PATH"], "SQUAWK_BIN": f"{tmp}/no-such-squawk", "SQUAWK_VERSION": os.environ.get("SQUAWK_VERSION", "")},
            capture_output=True, text=True,
        )
        if run.returncode == 0:
            fails.append("the command exited 0 with a missing binary")
        base = []
        for f, rules in m.BASELINE.items():
            for r, v in rules.items():
                base.extend([(f, r)] * (v[0] if isinstance(v, tuple) else 1))

        def fake_binary(name, entries):
            path = Path(tmp) / name
            body = json.dumps([{"file": f, "rule_name": r} for f, r in entries])
            path.write_text(f"#!/bin/sh\ncat <<'JSON'\n{body}\nJSON\n", encoding="utf-8")
            path.chmod(0o755)
            return str(path)

        rule_file = f"{m.A}/V6__key_origin.sql"
        rule_name = "constraint-missing-not-valid"
        problems, _ = m.check(tree(f"{tmp}/exact"), fake_binary("squawk-exact", base))
        if problems:
            fails.append(f"the baseline's own findings were not accepted: {problems}")
        problems, _ = m.check(tree(f"{tmp}/extra"), fake_binary("squawk-extra", base + [(rule_file, rule_name)]))
        if not any(rule_file in p and rule_name in p and "2" in p for p in problems):
            fails.append(f"a second finding of a baselined rule was not named with its count: {problems}")
    for f in fails:
        print(f"FAIL: {f}")
    if fails:
        return 1
    print(f"PASS migrations_squawk_selftest: the repo passes, {len(PLANTS)} planted lock hazards fail, removing them passes, a stale baseline entry and a missing binary fail")
    return 0


if __name__ == "__main__":
    sys.exit(main())
