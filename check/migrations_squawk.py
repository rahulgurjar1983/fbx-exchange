import json
import os
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIRS = ["crates/fbx-io/migrations", "crates/fbx-api/migrations"]
PG_VERSION = "17"

EXCLUDED = {
    "prefer-robust-stmts": "each migration runs once, recorded by version; a half-applied one is a failed start the operator restores, not a rerun",
    "require-lock-timeout": "the single writer starts, migrates, then serves; waiting for a lock is correct, a timeout would turn a wait into a failed start",
    "require-statement-timeout": "same as the lock timeout: a bounded start already exists and a statement cut off midway leaves a half-applied schema",
    "prefer-bigint-over-int": "column widths are fixed by the record formats, not a lock or rewrite hazard",
    "prefer-bigint-over-smallint": "column widths are fixed by the record formats, not a lock or rewrite hazard",
    "prefer-identity": "style rule; nothing here takes a lock",
}

A = "crates/fbx-api/migrations"
I = "crates/fbx-io/migrations"
BASELINE = {
    f"{A}/V5__production_keys.sql": {
        "adding-not-nullable-field": (1, "already applied on every database; api_key is a small table"),
        "ban-drop-column": (1, "already applied on every database; the file replaces the column it drops"),
        "constraint-missing-not-valid": (2, "already applied on every database; CHECK constraints on the small api_key table"),
        "disallowed-unique-constraint": (1, "already applied on every database; unique on the small api_key table"),
    },
    f"{A}/V6__key_origin.sql": {"constraint-missing-not-valid": (1, "already applied; CHECK on the small api_key table")},
    f"{A}/V7__production_key_request.sql": {"constraint-missing-not-valid": (1, "already applied; CHECK on a small key-request table")},
    f"{A}/V8__pending_key_changes.sql": {"constraint-missing-not-valid": (1, "already applied; CHECK on a small pending-change table")},
    f"{A}/V9__pending_change_position.sql": {"constraint-missing-not-valid": (1, "already applied; CHECK on a small pending-change table")},
    f"{I}/V4__journal_account_index.sql": {"require-concurrent-index-creation": (1, "already applied on every database; edited never")},
    f"{I}/V5__journal_recovery_index.sql": {"require-concurrent-index-creation": (1, "already applied on every database; edited never")},
    f"{I}/V6__record_format_1.sql": {
        "adding-field-with-default": (1, "already applied on every database; edited never"),
        "require-concurrent-index-creation": (1, "already applied on every database; edited never"),
    },
    f"{I}/V12__restore_reads.sql": {"require-concurrent-index-creation": (1, "already applied; index on the restore table")},
    f"{I}/V16__segment_last_index.sql": {"require-concurrent-index-creation": (1, "already applied; index on the segment table, one row per segment")},
    f"{I}/V19__archive_walk.sql": {"adding-field-with-default": (1, "already applied; default on the segment table, one row per segment")},
}


def lint(root, binary):
    files = sorted(str(p.relative_to(root)) for d in DIRS for p in (root / d).glob("V*__*.sql"))
    excluded = ",".join(EXCLUDED)
    cmd = [binary, "--pg-version", PG_VERSION, "--exclude", excluded, "--reporter", "json", *files]
    try:
        run = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
    except OSError as e:
        raise RuntimeError(f"cannot run {binary}: {e}")
    if run.returncode not in (0, 1):
        raise RuntimeError(f"squawk exited {run.returncode}: {run.stderr.strip()}")
    try:
        found = json.loads(run.stdout or "[]")
    except json.JSONDecodeError as e:
        raise RuntimeError(f"squawk printed no JSON: {e}: {run.stderr.strip()}")
    return files, Counter((f["file"], f["rule_name"]) for f in found)


def check(root, binary):
    try:
        files, found = lint(root, binary)
    except RuntimeError as e:
        return [str(e)], 0
    problems = []
    allowed = {(f, r): n for f, rules in BASELINE.items() for r, (n, _) in rules.items()}
    for (f, r), got in sorted(found.items()):
        want = allowed.get((f, r), 0)
        if got > want:
            problems.append(f"{f} trips {r} {got} times, BASELINE allows {want}: fix the migration, or if it is safe on this database add it to BASELINE with a reason")
    for (f, r), want in sorted(allowed.items()):
        got = found.get((f, r), 0)
        if got >= want:
            continue
        if f not in files:
            problems.append(f"baseline entry {f} {r} no longer applies: the file is gone")
        else:
            problems.append(f"baseline entry {f} {r} trips {got} times, BASELINE expects {want}: lower or remove it")
    return problems, len(files)


def main():
    binary = os.environ.get("SQUAWK_BIN", "")
    want = os.environ.get("SQUAWK_VERSION", "")
    if not binary or not want:
        print("FAIL: SQUAWK_BIN and SQUAWK_VERSION are required")
        return 1
    try:
        got = subprocess.run([binary, "--version"], capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError) as e:
        print(f"FAIL: cannot run {binary}: {e}")
        return 1
    if got != f"squawk {want}":
        print(f"FAIL: {binary} is '{got}', not squawk {want}")
        return 1
    problems, linted = check(ROOT, binary)
    for p in problems:
        print(f"FAIL: {p}")
    if problems:
        return 1
    print(f"PASS migrations_squawk: squawk {want} (PostgreSQL {PG_VERSION}) linted {linted} migrations in both directories; every finding is in the {sum(n for rules in BASELINE.values() for n, _ in rules.values())}-entry baseline and every baseline entry still trips; {len(EXCLUDED)} rules excluded by name")
    return 0


if __name__ == "__main__":
    sys.exit(main())
