import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from openapi_check import Broken, routes

ROOT = HERE.parent
HTTP = ROOT / "crates/fbx-api/src/http.rs"
CASES = ROOT / "crates/fbx-api/tests/read_journal/routes.tsv"


def check(source, cases):
    registered = routes(source)
    start = source.index("pub fn router(&self) -> Router {")
    router = source[start:source.index(".with_state(", start)]
    if re.search(r"\b(?:any|any_service|get_service|head|on|on_service|merge|nest|nest_service|route_service)\s*\(", router):
        raise Broken("the router uses a registration the large-journal check cannot walk")
    for path in re.findall(r'\.route\(\s*"([^"]+)"', router):
        if path not in registered:
            raise Broken(f"the large-journal check cannot identify the method for {path}")
    reads = {path for path, methods in registered.items() if "get" in methods}
    listed = set()
    for line in cases.splitlines():
        fields = line.split()
        if len(fields) != 5 or fields[1] not in {"public", "key", "cookie"} or fields[3] not in {"-", "journal"}:
            raise Broken(f"invalid large-journal route case {line!r}")
        path = fields[0]
        if path in listed:
            raise Broken(f"duplicate large-journal route case for GET {path}")
        listed.add(path)
    if missing := sorted(reads - listed):
        raise Broken(f"no large-journal case for {', '.join(missing)}")
    if extra := sorted(listed - reads):
        raise Broken(f"large-journal cases no longer in the router for {', '.join(extra)}")
    return len(reads)


def main():
    try:
        count = check(HTTP.read_text(), CASES.read_text())
    except Broken as exc:
        sys.exit(f"FAIL: {exc}")
    print(f"PASS: {count} registered GET routes have large-journal cases")


if __name__ == "__main__":
    main()
