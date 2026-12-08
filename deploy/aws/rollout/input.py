import json
import re
import sys
from pathlib import Path

REQUIRED = {"from", "backup_from_seq", "expected_changed_tasks", "expected_migrations", "expected_new_settings"}
ALLOWED = REQUIRED | {"new_routes"}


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
        fail(f"has keys {sorted(spec)}; it takes exactly {sorted(REQUIRED)} and may add new_routes")
    if not isinstance(spec["from"], str) or not re.fullmatch(r"[0-9a-f]{40}", spec["from"]):
        fail("names a from that is not a full 40-hex commit")
    if type(spec["backup_from_seq"]) is not int or spec["backup_from_seq"] < 0:
        fail("has a backup_from_seq that is not a whole number")
    for key in ("expected_changed_tasks", "expected_new_settings"):
        if not isinstance(spec[key], list) or not all(isinstance(v, str) and v for v in spec[key]):
            fail(f"has a {key} that is not a list of names")
    migrations = spec["expected_migrations"]
    if not isinstance(migrations, dict) or set(migrations) != {"journal", "identity"} \
            or not all(isinstance(v, list) and all(type(n) is int and n > 0 for n in v) for v in migrations.values()):
        fail("has expected_migrations that is not {journal: [versions], identity: [versions]}")
    routes = spec.get("new_routes", [])
    if not isinstance(routes, list) or not all(isinstance(r, dict) and isinstance(r.get("path"), str) and isinstance(r.get("status"), int) for r in routes):
        fail("has new_routes that are not objects with a path and a status")
    if len(sys.argv) == 3:
        print(spec[sys.argv[2]] if isinstance(spec[sys.argv[2]], (str, int)) else json.dumps(spec[sys.argv[2]]))


if __name__ == "__main__":
    main()
