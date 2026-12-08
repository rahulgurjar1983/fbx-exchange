import hashlib
import json
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

REF = re.compile(r'(?:href|src)="(/[^"?]+)\?v=([0-9a-f]{64})"')


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


OPENER = urllib.request.build_opener(NoRedirect())


def fetch(base, path):
    try:
        r = OPENER.open(urllib.request.Request(base + path, headers={"User-Agent": "fbx-rollout-routes"}), timeout=20)
    except urllib.error.HTTPError as e:
        r = e
    except OSError as e:
        sys.exit(f"FAIL: {base}{path} is unreachable: {e}")
    body = r.read()
    return r.status, {k.lower(): v for k, v in r.headers.items()}, body


def routes(standing, spec):
    merged = {r["path"]: r for r in json.loads(Path(standing).read_text())["routes"]}
    for r in json.loads(Path(spec).read_text()).get("new_routes", []):
        merged[r["path"]] = r
    return list(merged.values())


def check(base, route):
    problems = []
    status, headers, body = fetch(base, route["path"])
    if status != route["status"]:
        problems.append(f"status {status}, want {route['status']}")
    if "content_type" in route and route["content_type"] not in headers.get("content-type", ""):
        problems.append(f"content type {headers.get('content-type', '')!r}, want {route['content_type']!r}")
    if "cache_control" in route and headers.get("cache-control", "") != route["cache_control"]:
        problems.append(f"cache control {headers.get('cache-control', '')!r}, want {route['cache_control']!r}")
    if len(body) < route.get("min_bytes", 0):
        problems.append(f"{len(body)} bytes, want at least {route['min_bytes']}")
    if route.get("fingerprints"):
        refs = REF.findall(body.decode("utf-8", "replace"))
        if not refs:
            problems.append("no ?v= fingerprinted reference in the page")
        for ref, want in refs:
            _, _, served = fetch(base, ref)
            if hashlib.sha256(served).hexdigest() != want:
                problems.append(f"{ref}?v= is not the sha256 of the served bytes")
    return problems


def main():
    if len(sys.argv) != 4:
        sys.exit("usage: routes.py <origin> <routes file> <rollout input file>")
    base, failed = sys.argv[1].rstrip("/"), 0
    for route in routes(sys.argv[2], sys.argv[3]):
        problems = check(base, route)
        failed += bool(problems)
        print(f"{'FAIL' if problems else 'PASS'} {route['path']}" + (f": {'; '.join(problems)}" if problems else ""))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
