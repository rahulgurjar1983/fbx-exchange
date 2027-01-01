import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ROUTES = ROOT / "crates/fbx-api/src/http.rs"
PATHS = ROOT / "deploy/front/cors.d/public-paths.conf"

PUBLIC = {"/v1/status", "/v1/live", "/v1/markets", "/v1/ticker", "/v1/trades", "/v1/candles", "/v1/book", "/v1/leaderboard", "/v1/agents/notes", "/v1/league/weeks", "/v1/league/weeks/{week}"}
SIGNED_IN = {
    "/v1/backup-position", "/v1/balance", "/v1/deposit-address", "/v1/rails", "/v1/deposits",
    "/v1/withdrawals", "/v1/orders/open", "/v1/orders/history", "/v1/fills", "/v1/history",
    "/v1/session", "/v1/keys", "/v1/leaderboard/me",
}
GET_ROUTE = re.compile(r'"(/v1/[^"]+)",\s*(?:\w+\(\w+\)\.)*(?:axum::routing::)?get\(|"(/v1/[^"]+)",\s*\w+\(\w+\)(?:\.\w+\(\w+\))*\.get\(')


def get_routes(source):
    return {a or b for a, b in GET_ROUTE.findall(source)}


def allowed(conf):
    for line in conf.splitlines():
        parts = line.split()
        if parts and parts[0] == "path":
            listed = set(parts[1:])
            return listed | {
                path for path in PUBLIC
                if re.sub(r"/\{[^}]+\}$", "/*", path) in listed
            }
    raise ValueError("public-paths.conf has no path line")


def problems(source, conf):
    found, listed = get_routes(source), allowed(conf)
    out = []
    for path in sorted(found - PUBLIC - SIGNED_IN):
        out.append(f"GET {path} is in neither PUBLIC nor SIGNED_IN of check/public_cors.py; a public signed-out read goes on the CORS list in deploy/front/cors.d/public-paths.conf")
    for path in sorted(PUBLIC & found - listed):
        out.append(f"public GET {path} is missing from deploy/front/cors.d/public-paths.conf")
    for path in sorted(SIGNED_IN & listed):
        out.append(f"signed-in GET {path} must not be on the CORS list")
    for path in sorted((PUBLIC | SIGNED_IN) - found):
        out.append(f"{path} is classified in check/public_cors.py but is not a GET route in http.rs")
    return out


def selftest():
    source, conf = ROUTES.read_text(), PATHS.read_text()
    if problems(source, conf):
        sys.exit("FAIL: the repo's own routes do not pass: " + "; ".join(problems(source, conf)))
    if not PUBLIC <= get_routes(source):
        sys.exit("FAIL: a public route is not found in http.rs")
    new_route = source.replace('.route("/v1/history", get(history))', '.route("/v1/history", get(history))\n.route("/v1/newreads", get(newreads))')
    missing = problems(new_route, conf)
    if len(missing) != 1 or "/v1/newreads" not in missing[0]:
        sys.exit(f"FAIL: an unclassified new GET route was not refused: {missing}")
    for path in ("/v1/ticker", "/v1/trades", "/v1/candles", "/v1/book"):
        gone = problems(source, conf.replace(f" {path}", ""))
        if len(gone) != 1 or path not in gone[0]:
            sys.exit(f"FAIL: {path} missing from the CORS list was not refused: {gone}")
    leaked = problems(source, conf.rstrip("\n") + " /v1/balance\n")
    if len(leaked) != 1 or "/v1/balance" not in leaked[0]:
        sys.exit(f"FAIL: a signed-in route on the CORS list was not refused: {leaked}")
    print("PASS: every GET route is classified, every public one is on the CORS list, and no signed-in one is")


if __name__ == "__main__":
    selftest()
