import json
import re
import sys
from pathlib import Path

REQUIRED = {"from", "expected_changed_tasks", "expected_migrations", "expected_new_settings", "expected_changed_files"}
ALLOWED = REQUIRED | {"new_routes", "first_backup", "sign_up", "book_open_max", "account_open_max", "account_order_max", "order_window", "compressed_snapshots", "pruned_snapshots", "format3_switch", "format2_step", "expected_task_exceptions"}
LIMITS = {"book_open_max": 10000, "account_open_max": 200, "account_order_max": 2000, "order_window": 345600}
SIGN_UP = ("invited", "open")
FILES = {"Caddyfile.pilot", "compose.yaml", "compose.identity.yaml", "compose.invites.yaml", "compose.cert.yaml", "compose.pilot.yaml",
         "compose.pilot-identity.yaml", "compose.backup.yaml", "compose.pilot-backup.yaml", "fbx-pilot.service", "kratos.yml", "invites"}


def fail(message):
    sys.exit(f"FAIL: the input file {message}")


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit("usage: input.py <input file> [field]")
    try:
        spec = json.loads(Path(sys.argv[1]).read_text())
    except (OSError, ValueError) as e:
        fail(f"is unreadable: {e}")
    if not isinstance(spec, dict):
        fail("is not a JSON object")
    if set(spec) - ALLOWED or REQUIRED - set(spec):
        fail(f"has keys {sorted(spec)}; it takes exactly {sorted(REQUIRED)} and may add new_routes, first_backup, sign_up, book_open_max, account_open_max, account_order_max, order_window, compressed_snapshots, pruned_snapshots, format3_switch, format2_step and expected_task_exceptions")
    if not isinstance(spec["from"], str) or not re.fullmatch(r"[0-9a-f]{40}", spec["from"]):
        fail("names a from that is not a full 40-hex commit")
    for key in ("expected_changed_tasks", "expected_new_settings", "expected_changed_files"):
        if not isinstance(spec[key], list) or not all(isinstance(v, str) and v for v in spec[key]):
            fail(f"has a {key} that is not a list of names")
    if set(spec["expected_changed_files"]) - FILES:
        fail(f"names files the settings record does not hold: {sorted(set(spec['expected_changed_files']) - FILES)}; it holds {sorted(FILES)}")
    migrations = spec["expected_migrations"]
    if not isinstance(migrations, dict) or set(migrations) != {"journal", "identity"} \
            or not all(isinstance(v, list) and all(type(n) is int and n > 0 for n in v) for v in migrations.values()):
        fail("has expected_migrations that is not {journal: [versions], identity: [versions]}")
    routes = spec.get("new_routes", [])
    if not isinstance(routes, list) or not all(isinstance(r, dict) and isinstance(r.get("path"), str) and isinstance(r.get("status"), int) for r in routes):
        fail("has new_routes that are not objects with a path and a status")
    if "first_backup" in spec and spec["first_backup"] is not True:
        fail("has a first_backup that is not true; leave it out when an earlier backup is on the host")
    if "sign_up" in spec and (not isinstance(spec["sign_up"], str) or spec["sign_up"] not in SIGN_UP):
        fail(f"has a sign_up of {json.dumps(spec['sign_up'])}; it is \"invited\" or \"open\", and leaving it out means invited")
    for key, most in LIMITS.items():
        if key in spec and not (type(spec[key]) is int and 1 <= spec[key] <= most):
            fail(f"has a {key} of {json.dumps(spec[key])}; it is a whole number from 1 to {most}, and leaving it out keeps the play's own")
    if "compressed_snapshots" in spec and type(spec["compressed_snapshots"]) is not bool:
        fail(f"has a compressed_snapshots of {json.dumps(spec['compressed_snapshots'])}; it is true or false, and leaving it out means false")
    if "pruned_snapshots" in spec and type(spec["pruned_snapshots"]) is not bool:
        fail(f"has a pruned_snapshots of {json.dumps(spec['pruned_snapshots'])}; it is true or false, and leaving it out means false")
    if "format3_switch" in spec and type(spec["format3_switch"]) is not bool:
        fail(f"has a format3_switch of {json.dumps(spec['format3_switch'])}; it is true or false, and leaving it out means false")
    if "format2_step" in spec and not (isinstance(spec["format2_step"], str) and re.fullmatch(r"[0-9a-f]{64}", spec["format2_step"])):
        fail(f"has a format2_step of {json.dumps(spec['format2_step'])}; it is 64 lower-case hex, the SHA-256 of the step file, and leaving it out means off")
    exceptions = spec.get("expected_task_exceptions", {})
    if not isinstance(exceptions, dict) or not all(isinstance(k, str) and k.strip() and isinstance(v, str) and v.strip() for k, v in exceptions.items()):
        fail(f"has expected_task_exceptions of {json.dumps(exceptions)}; it maps each task name U1 should not judge to a non-empty reason")
    if len(sys.argv) == 3:
        v = spec.get(sys.argv[2], "invited" if sys.argv[2] == "sign_up" else "")
        if sys.argv[2] in ("compressed_snapshots", "pruned_snapshots", "format3_switch"):
            v = "true" if v is True else ""
        print(v if isinstance(v, (str, int)) else json.dumps(v))


if __name__ == "__main__":
    main()
