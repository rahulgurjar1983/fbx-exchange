import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.parse import urlsplit

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_compose

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"
AWS = DEPLOY / "aws"
API = ROOT / "crates" / "fbx-api" / "src"
DOMAIN = "pilot.localhost"
LOG_DIR = "/var/log/fbx-front"
LOG_FILE = f"{LOG_DIR}/access.log"
HOST_LOG_DIR = "/opt/fbx/caddy/log"
FRONT_UID = "65532"
BOUND_S = 90
OVERSIZED = 6000
HUGE = 1100000
REFUSED = {400, 404, 431, 502}
SENTINEL = "/app.css"
ABORTED = "aborting with incomplete response"
METHODS = {"GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"}
BROWSERS = {"edge", "firefox", "chrome", "safari", "curl", "other"}
DEVICES = {"tablet", "mobile", "desktop", "other"}
FIELDS = {"level", "ts", "logger", "msg", "method", "path", "remote_ip", "ua_browser", "ua_device", "tls_version", "status", "size",
          "bytes_read", "duration", "upstream_latency_ms", "upstream_duration_ms"}
AGENT = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1"
ROLL = {"roll_size_mb": 20, "roll_keep": 30, "roll_keep_days": 30, "mode": "0640"}
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))


def docker(*args, check=True, timeout=600):
    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=False)
    if check and r.returncode != 0:
        fail(f"docker {args[0]} exited {r.returncode}: {r.stderr.strip()[-800:]}")
    return r


def caddy_image():
    found = re.findall(r"^COPY --from=(caddy:\S+) /usr/bin/caddy ", (DEPLOY / "front" / "Dockerfile").read_text(), re.M)
    if len(found) != 1 or "@sha256:" not in found[0]:
        fail(f"deploy/front/Dockerfile does not copy Caddy from one image pinned by digest: {found}")
    return found[0]


def render(dest):
    r = subprocess.run(["ansible", "all", "-i", "localhost,", "-c", "local", "-m", "ansible.builtin.template",
                        "-a", f"src={AWS / 'Caddyfile.pilot.j2'} dest={dest} mode=0644", "-e", f"pilot_domain={DOMAIN}"],
                       capture_output=True, text=True, timeout=300, check=False)
    if r.returncode != 0:
        fail(f"ansible could not render Caddyfile.pilot.j2: {(r.stdout + r.stderr)[-800:]}")


def planted():
    return {k: f"{k}-{secrets.token_hex(8)}" for k in ("cookie", "bearer", "query", "csrf", "body", "flow", "plain", "mail")}


def planted_paths():
    keys = ("unknown", "static", "recovery", "verify", "address", "double", "dotdot", "dot", "oversized", "plain_probe", "admin", "escape", "huge",
            "ua", "uamail", "method", "xff", "h2path", "host", "authority", "malformed", "malformedh", "tohttps", "sni", "down", "downq", "reset", "resetq")
    found = {k: f"fbxplant{k.replace('_', '')}{secrets.token_hex(8)}" for k in keys}
    found["long"] = f"fbxplantlong{secrets.token_hex(48)}"
    return found


def requests(p):
    https = f"https://{DOMAIN}:8443"
    secret_headers = ["-H", f"Cookie: ory_kratos_session={p['cookie']}", "-H", f"Authorization: Bearer {p['bearer']}",
                      "-H", f"X-CSRF-Token: {p['csrf']}"]
    return [
        ("/v1/markets", "GET", secret_headers + [f"{https}/v1/markets?token={p['query']}"]),
        ("/v1/orders", "POST", secret_headers + ["-X", "POST", "--data", f'{{"note":"{p["body"]}"}}', f"{https}/v1/orders"]),
        ("/v1/orders/{id}", "GET", [f"{https}/v1/orders/36341?token={p['query']}"]),
        ("/v1/orders/open", "GET", [f"{https}/v1/orders/open"]),
        ("/v1/keys/{id}/addresses", "DELETE", ["-X", "DELETE", f"{https}/v1/keys/k-{p['query']}/addresses"]),
        ("other", "GET", [f"{https}/v1/{p['mail']}%40example.test/x"]),
        ("other", "GET", [f"{https}/v1/{p['mail']}@example.test"]),
        ("/v1/keys/{id}/confirm", "POST", ["-X", "POST", f"{https}/v1/keys/{p['plain']}@example.test/confirm"]),
        ("/auth/self-service/verification/flows", "GET", [f"{https}/auth/self-service/verification/flows?id={p['flow']}"]),
        ("/auth/self-service/login/browser", "GET", secret_headers + [f"{https}/auth/self-service/login/browser?flow={p['flow']}"]),
        ("/", "GET", secret_headers + [f"{https}/"]),
        ("/app.js", "GET", [f"{https}/app.js?v={p['query']}"]),
        ("other", "GET", [f"{https}/admin"]),
        ("/v1/markets", "GET", secret_headers + [f"http://{DOMAIN}:8000/v1/markets?token={p['plain']}"]),
    ]


def probes(p):
    https = f"https://{DOMAIN}:8443"
    raw = "GET /v1/{} HTTP/1.1\r\nHost: " + DOMAIN + "\r\nConnection: close\r\n{}\r\n"
    return [
        ("unknown path", [f"{https}/v1/{p['unknown']}"], True),
        ("unknown static path", [f"{https}/{p['static']}.html"], True),
        ("recovery path", [f"{https}/auth/self-service/recovery/{p['recovery']}"], True),
        ("verification flow id in the path", [f"{https}/auth/self-service/verification/{p['verify']}"], True),
        ("address segment", [f"{https}/v1/orders/x/{p['address']}@example.test"], True),
        ("long token segment", [f"{https}/auth/{p['long']}"], True),
        ("double-encoded segment", ["--path-as-is", f"{https}/v1/{p['double']}%2540example.test"], True),
        ("dot-dot path", ["--path-as-is", f"{https}/v1/orders/../{p['dotdot']}"], True),
        ("trailing dot", ["--path-as-is", f"{https}/v1/markets/{p['dot']}."], True),
        ("oversized path", [f"{https}/v1/{p['oversized']}{'a' * OVERSIZED}"], True),
        ("plain HTTP unknown path", [f"http://{DOMAIN}:8000/{p['plain_probe']}"], True),
        ("refused admin path", [f"{https}/auth/admin/identities/{p['admin']}"], True),
        ("user agent with a token and an address", ["-A", f"Mozilla/5.0 {p['ua']} {p['uamail']}@example.test", f"{https}/v1/markets"], True),
        ("extension method", ["-X", f"FBXPLANT{p['method']}", f"{https}/v1/markets"], True),
        ("X-Forwarded-For", ["-H", f"X-Forwarded-For: {p['xff']}.example.test, 203.0.113.9", f"{https}/v1/markets"], True),
        ("HTTP/2 path", ["--http2", f"{https}/v1/{p['h2path']}"], True),
        ("HTTP/1.1 Host header", ["--http1.1", "-H", f"Host: {p['host']}.example.test", f"{https}/v1/markets"], None),
        ("HTTP/2 authority", ["--http2", "-H", f"Host: {p['authority']}.example.test", f"{https}/v1/markets"], None),
        ("bad escape", ["--http1.1", "--path-as-is", f"{https}/v1/{p['escape']}%zz"], False),
        ("path over the header limit", ["--raw", "8000", raw.format(p["huge"] + "b" * HUGE, "")], False),
        ("malformed header line", ["--raw", "8000", raw.format(p["malformed"], f"no colon {p['malformedh']}\r\n")], False),
        ("plain HTTP to the HTTPS port", ["--raw", "8443", raw.format(p["tohttps"], "")], False),
        ("TLS for an unknown name", ["--resolve", f"{p['sni']}.example.test:8443:127.0.0.1", f"https://{p['sni']}.example.test:8443/v1/markets"], None),
    ]


def curl(name, args):
    if args and args[0] == "--raw":
        r = subprocess.run(["docker", "exec", "-i", name, "nc", "127.0.0.1", args[1]], input=args[2], capture_output=True, text=True,
                           timeout=60, check=False)
        head = r.stdout.replace("\r", "").splitlines()
        return (int(head[0].split()[1]) if head and head[0].startswith("HTTP/") else None), {}
    r = docker("exec", name, "curl", "-sk", "--max-time", "10", "--resolve", f"{DOMAIN}:8443:127.0.0.1", "--resolve",
               f"{DOMAIN}:8000:127.0.0.1", "-A", AGENT, "-D", "-", "-o", "/dev/null", *args, check=False, timeout=60)
    head = r.stdout.replace("\r", "").splitlines()
    status = int(head[0].split()[1]) if head and head[0].startswith("HTTP/") else None
    headers = {line.split(":", 1)[0].strip().lower(): line.split(":", 1)[1].strip() for line in head[1:] if ":" in line}
    return status, headers


def start(run, tmp, image):
    caddyfile = tmp / "Caddyfile"
    render(caddyfile)
    logs = tmp / "log"
    logs.mkdir()
    os.chmod(logs, 0o777)
    name = f"{run}-front"
    script = ("caddy respond --listen 127.0.0.1:8080 --status 200 --body stub >/dev/null 2>&1 & echo $! > /data/stub.pid; "
              "exec caddy run --config /etc/caddy/Caddyfile --adapter caddyfile")
    docker("run", "-d", "--name", name, "--network", "none", "--user", f"{FRONT_UID}:{FRONT_UID}", "--cap-drop", "ALL", "--cap-add", "NET_BIND_SERVICE",
           "--security-opt", "no-new-privileges:true", "--read-only", "--tmpfs", f"/data:uid={FRONT_UID}",
           "--tmpfs", f"/config:uid={FRONT_UID}", "-e", "XDG_DATA_HOME=/data", "-e", "XDG_CONFIG_HOME=/config",
           "-v", f"{caddyfile}:/etc/caddy/Caddyfile:ro", "-v", f"{DEPLOY / 'front' / 'site'}:/srv/site:ro",
           "-v", f"{logs}:{LOG_DIR}", "--entrypoint", "sh", image, "-c", script)
    deadline = time.monotonic() + BOUND_S
    while curl(name, [f"https://{DOMAIN}:8443/"])[0] != 200:
        if time.monotonic() > deadline:
            fail(f"Caddy did not serve https://{DOMAIN} within {BOUND_S} s: {docker('logs', name, check=False).stderr[-1500:]}")
        time.sleep(1)
    docker("exec", name, "sh", "-c", f": > {LOG_FILE}")
    return name


def entries_of(name):
    text = docker("exec", name, "cat", LOG_FILE).stdout
    out = []
    for line in text.splitlines():
        try:
            out.append(json.loads(line))
        except json.JSONDecodeError:
            out.append({"unparsed": line})
    return text, out


def log_checks(name, p):
    sent = requests(p)
    answers = [curl(name, args) for _, _, args in sent]
    deadline = time.monotonic() + BOUND_S
    text, entries = entries_of(name)
    while len(entries) < len(sent) and time.monotonic() < deadline:
        time.sleep(1)
        text, entries = entries_of(name)
    problems = []
    if len(entries) != len(sent):
        problems.append(f"the log has {len(entries)} entries for {len(sent)} requests")
    for key, value in p.items():
        if value in text:
            problems.append(f"the log holds the planted {key} value")
    for word in ("example.test", "Cookie", "Authorization", "X-Csrf-Token", "token="):
        if word.lower() in text.lower():
            problems.append(f"the log holds {word!r}")
    for (path, method, args), entry, (status, _) in zip(sent, entries, answers):
        keys = set(entry)
        if keys != FIELDS:
            problems.append(f"{method} {path}: keys {sorted(keys)}, not {sorted(FIELDS)} (extra {sorted(keys - FIELDS)}, missing {sorted(FIELDS - keys)})")
            continue
        if entry["path"] != path or entry["method"] != method:
            problems.append(f"logged {entry['method']} {entry['path']}, not {method} {path}")
        if entry["status"] != status:
            problems.append(f"{path}: logged status {entry['status']}, answered {status}")
        if (entry["ua_browser"], entry["ua_device"]) != ("safari", "mobile"):
            problems.append(f"{path}: the iPhone Safari agent is logged as {entry['ua_browser']!r}/{entry['ua_device']!r}, not safari/mobile")
        if entry["remote_ip"] != "127.0.0.0":
            problems.append(f"{path}: remote_ip {entry['remote_ip']!r}")
        plain = args[-1].startswith("http://")
        if entry["tls_version"] != (None if plain else "tls1.3"):
            problems.append(f"{path}: tls_version {entry['tls_version']!r}")
        proxied = not plain and urlsplit(args[-1]).path.startswith(("/v1/", "/auth/"))
        for key in ("upstream_latency_ms", "upstream_duration_ms"):
            if proxied != isinstance(entry[key], (int, float)):
                problems.append(f"{path}: {key} is {entry[key]!r}, proxied={proxied}")
        if not isinstance(entry["duration"], (int, float)) or not isinstance(entry["size"], int):
            problems.append(f"{path}: duration {entry['duration']!r} or size {entry['size']!r} is not a number")
        if not re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z", str(entry["ts"])):
            problems.append(f"{path}: ts {entry['ts']!r} is not RFC 3339 UTC")
    check("L.1", "front_log_keeps_the_fixed_fields_and_no_secret", problems)

    problems = []
    for (path, _, args), (status, headers) in zip(sent, answers):
        if not args[-1].startswith("http://") and "alt-svc" in headers:
            problems.append(f"{path} answered alt-svc {headers['alt-svc']!r}")
    if not any(status == 200 for status, _ in answers):
        problems.append("no request was answered 200, so the headers prove nothing")
    check("L.3", "front_does_not_advertise_http3", problems)


def upstream_probes(name, p):
    https = f"https://{DOMAIN}:8443"
    answers = []
    docker("exec", name, "sh", "-c", "kill $(cat /data/stub.pid)")
    for args in ([f"{https}/v1/{p['down']}"], [f"{https}/auth/self-service/recovery/{p['down']}x?token={p['downq']}"]):
        answers.append(("upstream down", curl(name, args)[0]))
    answers.append(("upstream down on a template", curl(name, [f"{https}/v1/markets"])[0]))
    own = "HTTP/1.1 503 Service Unavailable\\r\\nRetry-After: 1\\r\\nContent-Length: 2\\r\\nConnection: close\\r\\n\\r\\n{}"
    docker("exec", "-d", name, "sh", "-c", f"echo $$ > /data/own.pid; while :; do printf '{own}' | timeout 2 nc -l -p 8080; done")
    deadline = time.monotonic() + BOUND_S
    while True:
        status = curl(name, [f"{https}/v1/markets"])[0]
        answers.append(("exchange answered 503", status))
        if status == 503 or time.monotonic() > deadline:
            break
        time.sleep(1)
    docker("exec", name, "sh", "-c", "kill $(cat /data/own.pid)")
    partial = "HTTP/1.1 200 OK\\r\\nContent-Length: 4096\\r\\n\\r\\npartial"
    docker("exec", "-d", name, "sh", "-c", f"echo $$ > /data/reset.pid; while :; do printf '{partial}' | timeout 2 nc -l -p 8080; done")
    deadline = time.monotonic() + BOUND_S
    while True:
        status = curl(name, [f"{https}/v1/{p['reset']}?q={p['resetq']}"])[0]
        answers.append(("upstream reset mid-response", status))
        if ABORTED in docker("logs", name, check=False).stderr or time.monotonic() > deadline:
            break
        time.sleep(1)
    docker("exec", name, "sh", "-c", "kill $(cat /data/reset.pid)")
    return answers


def probe_checks(name, p):
    known = len(requests(planted()))
    sent = probes(p)
    answers = [(what, curl(name, args)[0], logged) for what, args, logged in sent]
    upstream = upstream_probes(name, p)
    curl(name, [f"https://{DOMAIN}:8443{SENTINEL}"])
    deadline = time.monotonic() + BOUND_S
    text, entries = entries_of(name)
    while not any(e.get("path") == SENTINEL for e in entries[known:]) and time.monotonic() < deadline:
        time.sleep(1)
        text, entries = entries_of(name)
    problems = []
    low = known + sum(1 for _, _, logged in answers if logged) + 1
    high = low + sum(1 for _, _, logged in answers if logged is None) + len(upstream)
    if not low <= len(entries) <= high:
        problems.append(f"the log has {len(entries)} entries, not {low} to {high}: {known} requests, the logged probes and the sentinel")
    if not entries or entries[-1].get("path") != SENTINEL:
        problems.append("the sentinel request sent after the probes is not the log's last entry")
    templates, errors = caddy_templates()
    problems += errors
    every = docker("exec", name, "sh", "-c", f"cat {LOG_DIR}/*").stdout
    container = docker("logs", name, check=False)
    for key, value in p.items():
        if value in every:
            problems.append(f"a file in {LOG_DIR} holds the planted {key} value")
        if value in container.stdout:
            problems.append(f"the front's stdout (the journal on the host) holds the planted {key} value")
        if value in container.stderr:
            problems.append(f"the front's stderr (the journal on the host) holds the planted {key} value")
    if "example.test" in every + container.stdout + container.stderr:
        problems.append("a log holds a planted address or host name")
    for entry in entries:
        if entry.get("path") not in templates | {"other"}:
            problems.append(f"an entry's path is {entry.get('path')!r}, neither a route template nor 'other'")
        if entry.get("method") not in METHODS | {"other"}:
            problems.append(f"an entry's method is {entry.get('method')!r}, neither a standard method nor 'other'")
        if entry.get("ua_browser") not in BROWSERS or entry.get("ua_device") not in DEVICES:
            problems.append(f"an entry's user agent is {entry.get('ua_browser')!r}/{entry.get('ua_device')!r}, outside the fixed vocabulary")
        if entry.get("remote_ip") != "127.0.0.0":
            problems.append(f"an entry's remote_ip is {entry.get('remote_ip')!r}, not the /24 127.0.0.0")
    statuses = {status for _, status, _ in answers} | {status for _, status in upstream}
    if not REFUSED <= statuses:
        problems.append(f"the probes were answered {sorted(map(str, statuses))}, which do not include every refusal {sorted(REFUSED)}: {answers} {upstream}")
    if [s for w, s in upstream if w.startswith("upstream down")] != [502, 502, 502]:
        problems.append(f"the upstream probes were answered {upstream}, not 502 three times while the upstream was down")
    if ABORTED not in container.stderr:
        problems.append("the front's stderr shows no aborted response, so its error log was not exercised")
    lost = [e for e in entries if e.get("path") == "/v1/markets" and e.get("status") == 502]
    if not lost or any(e.get("upstream_latency_ms") is not None for e in lost):
        problems.append(f"no access entry shows /v1/markets answered 502 with upstream_latency_ms null while the upstream was down: {lost}")
    own = [e for e in entries if e.get("path") == "/v1/markets" and e.get("status") == 503]
    if not own or not all(isinstance(e.get("upstream_latency_ms"), (int, float)) for e in own):
        problems.append(f"no access entry shows the exchange's own 503 on /v1/markets with a numeric upstream_latency_ms: {own}")
    check("L.5", "front_log_records_only_route_templates_whatever_the_path", problems)


def rust_body(path, start):
    text = path.read_text()
    at = text.find(start)
    if at < 0:
        return None
    depth, i = 0, text.index("{", at)
    for j in range(i, len(text)):
        depth += {"{": 1, "}": -1}.get(text[j], 0)
        if depth == 0:
            return text[i:j + 1]
    return None


def without_tests(text):
    out, i = [], 0
    while True:
        at = text.find("#[cfg(test)]", i)
        if at < 0:
            out.append(text[i:])
            return "".join(out)
        out.append(text[i:at])
        out.append("\n" * text.count("\n", at, item_end(text, at + len("#[cfg(test)]"))))
        i = item_end(text, at + len("#[cfg(test)]"))


def item_end(text, i):
    depth = 0
    while i < len(text):
        c = text[i]
        if text.startswith("//", i):
            i = text.find("\n", i)
            i = len(text) if i < 0 else i
            continue
        raw = re.match(r'r(#*)"', text[i:i + 8])
        if raw and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            close = '"' + raw.group(1)
            i = text.find(close, i + len(raw.group(0)))
            i = len(text) if i < 0 else i + len(close)
            continue
        if c == '"':
            i += 1
            while i < len(text) and text[i] != '"':
                i += 2 if text[i] == "\\" else 1
            i += 1
            continue
        if c == "'" and re.match(r"'(\\.|[^\\'])'", text[i:i + 4]):
            i += len(re.match(r"'(\\.|[^\\'])'", text[i:i + 4]).group(0))
            continue
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i + 1
        elif c == ";" and depth == 0:
            return i + 1
        i += 1
    return i


COMPOSITION = re.compile(r"\.(route|route_service|route_layer|nest|nest_service|merge|fallback|fallback_service)\s*\(")
KNOWN_COMPOSITION = {
    ("http.rs", "pub fn router(&self) -> Router {"): {"route"},
    ("auth.rs", "pub fn router(&self) -> Router {"): {"route"},
    ("main.rs", "async fn serve("): {"merge"},
    ("internal.rs", "impl Routes {"): {"route"},
    ("internal.rs", "fn with_state_routes("): {"route"},
    ("unavailable.rs", "pub fn holding(state: State) -> axum::Router {"): {"route", "fallback"},
}


def composition_problems():
    problems = []
    for path in sorted(API.rglob("*.rs")):
        text = without_tests(path.read_text())
        spans = []
        for (name, start), kinds in KNOWN_COMPOSITION.items():
            if path.name == name:
                at = text.find(start)
                if at < 0:
                    problems.append(f"{path.relative_to(ROOT)} has no {start!r}, where this check expects its router assembly")
                    continue
                spans.append((at, item_end(text, at), kinds))
        for m in COMPOSITION.finditer(text):
            if not any(a <= m.start() < b and m.group(1) in kinds for a, b, kinds in spans):
                line = text.count("\n", 0, m.start()) + 1
                problems.append(f"{path.relative_to(ROOT)}:{line} composes a router with .{m.group(1)}() outside the assembly this check reads: "
                                "read its routes here and give each a template")
    main = without_tests((API / "main.rs").read_text())
    merges = re.findall(r"\.merge\(([^)]*)\)", main)
    if merges != ["proxy.router("]:
        problems.append(f"main.rs merges {merges} into the public router, not the proxy's router alone")
    return problems


def api_routes():
    problems, routes = [], set()
    http = rust_body(API / "http.rs", "pub fn router(&self) -> Router {")
    auth_router = rust_body(API / "auth.rs", "pub fn router(&self) -> Router {")
    route_fn = rust_body(API / "auth.rs", "fn route(method: &Method, path: &str) -> Option<Route> {")
    flows = re.search(r'^const FLOWS: \[&str; \d+\] = \[([^\]]*)\];', (API / "auth.rs").read_text(), re.M)
    holding = rust_body(API / "unavailable.rs", "pub fn holding(state: State) -> axum::Router {")
    if None in (http, auth_router, route_fn, flows, holding):
        return set(), ["crates/fbx-api's router(), the proxy's router(), route(), FLOWS or the standby's holding() is not where this check reads them"]
    routes |= set(re.findall(r'\.route\(\s*"([^"]+)"', http))
    routes |= set(re.findall(r'\.route\(\s*"([^"]+)"', holding))
    for r in re.findall(r'\.route\(\s*"([^"]+)"', auth_router):
        if r != "/auth/{*rest}":
            routes.add(r)
    understood = set()
    for literal in re.findall(r'path == "([^"]+)"', route_fn):
        routes.add("/auth" + literal)
        understood.add(literal)
    prefix = re.findall(r'path\.strip_prefix\("([^"]+)"\)', route_fn)
    if prefix != ["/self-service/"]:
        return set(), [f"route() strips {prefix}, not the one prefix /self-service/ this check understands"]
    understood.add("/self-service/")
    for literal in re.findall(r'rest == "([^"]+)"', route_fn):
        routes.add("/auth/self-service/" + literal)
        understood.add(literal)
    tails = re.findall(r'tail == "([^"]+)"', route_fn)
    understood |= set(tails)
    if "tail.is_empty()" in route_fn:
        tails.append("")
    for flow in re.findall(r'"([^"]+)"', flows.group(1)):
        for tail in tails:
            routes.add(f"/auth/self-service/{flow}{tail}")
    for literal in re.findall(r'"([^"]*)"', route_fn):
        if literal not in understood:
            problems.append(f"route() holds {literal!r}, which this check does not understand: classify the new /auth route in the log's templates and here")
    return routes, problems


def site_routes():
    site = DEPLOY / "front" / "site"
    files = {"/" + str(f.relative_to(site)) for f in site.rglob("*") if f.is_file()}
    return files | ({"/"} if "/index.html" in files else set())


def caddy_templates():
    text = (AWS / "Caddyfile.pilot.j2").read_text()
    block = re.search(r"^\tmap \{http\.request\.uri\.path\} \{fbx_log_path\} \{\n(.*?)^\t\}", text, re.M | re.S)
    if block is None:
        return set(), ["Caddyfile.pilot.j2 has no map of the request path to {fbx_log_path}"]
    templates, problems = set(), []
    lines = [line.strip() for line in block.group(1).splitlines() if line.strip()]
    if not lines or lines[-1] != "default other":
        problems.append(f"the path map does not end in 'default other': {lines[-1:]}")
    for line in lines[:-1]:
        parts = line.split(" ")
        if len(parts) != 2 or not parts[0].startswith("~"):
            problems.append(f"the path map has a line that is not one regexp and its template: {line!r}")
            continue
        rx, template = parts
        want = "~^" + "".join("[^/]+" if part == "{id}" else re.sub(r"([.+*?()\[\]^$|\\])", r"\\\1", part)
                              for part in re.split(r"(\{id\})", template)) + "$"
        if rx != want:
            problems.append(f"{template}'s regexp is {rx!r}, not the one its template allows ({want!r})")
        templates.add(template)
    return templates, problems


def source_checks():
    templates, problems = caddy_templates()
    routes, errors = api_routes()
    problems += errors + composition_problems()
    known = routes | site_routes()
    for route in sorted(known - templates):
        problems.append(f"{route} is served but has no template in the request log's path map")
    for template in sorted(templates - known):
        problems.append(f"the path map's {template} is no route the API, the proxy or the site serves")
    check("L.6", "every_served_route_is_a_log_template_and_nothing_else_is", problems)


def roll_checks(name):
    problems = []
    mode = docker("exec", name, "stat", "-c", "%a %u", LOG_FILE, check=False).stdout.split()
    if mode != ["640", FRONT_UID]:
        problems.append(f"{LOG_FILE} is {mode}, not 640 owned by {FRONT_UID}")
    adapted = docker("exec", name, "caddy", "adapt", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile", check=False)
    try:
        logs = json.loads(adapted.stdout).get("logging", {}).get("logs", {})
    except json.JSONDecodeError:
        logs = {}
    writers = [v.get("writer", {}) for k, v in logs.items() if k != "default"]
    if not writers:
        problems.append(f"the adapted config has no access log writer: {adapted.stderr[-400:]}")
    for writer in writers:
        if writer.get("filename") != LOG_FILE:
            problems.append(f"a writer goes to {writer.get('filename')}, not {LOG_FILE}")
        for key, want in ROLL.items():
            if writer.get(key) != want:
                problems.append(f"the writer's {key} is {writer.get(key)!r}, not {want!r}")
    check("L.2", "front_log_file_is_0640_and_rolls_within_its_bound", problems)


def host_checks(tmp):
    problems = []
    deploy, secrets_dir, invites = tmp / "model", tmp / "model-state" / "secrets", tmp / "model-invites"
    deploy.mkdir()
    invites.mkdir()
    (tmp / "model-state" / "docker").mkdir(parents=True)
    made = subprocess.run([str(DEPLOY / "make-secrets.sh"), str(secrets_dir)], capture_output=True, text=True,
                          timeout=120, check=False)
    if made.returncode != 0:
        fail(f"make-secrets.sh exited {made.returncode}")
    for dest, src in pilot_compose.shipped().items():
        if src.is_file():
            shutil.copy(src, deploy / dest)
    m, error = pilot_compose.model(deploy, pilot_compose.host_env(secrets_dir, invites, "certification"))
    if error is not None:
        fail(f"the pilot's compose files do not merge: {error}")
    mounts = [v for v in m["services"]["front"].get("volumes") or [] if v.get("target") == LOG_DIR]
    if len(mounts) != 1 or mounts[0].get("source") != HOST_LOG_DIR or mounts[0].get("read_only"):
        problems.append(f"front mounts {mounts} at {LOG_DIR}, not {HOST_LOG_DIR} read-write")
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())
    dirs = [i for t in play[0]["tasks"] if t.get("name") == "Caddy's directories" for i in t.get("loop", [])]
    want = {"path": HOST_LOG_DIR, "owner": FRONT_UID, "mode": "0750"}
    if want not in dirs:
        problems.append(f"pilot.yml's Caddy's directories are {dirs}, without {want}")
    check("L.4", "the_host_keeps_the_front_log_outside_the_container", problems)


def main():
    for tool in ("docker", "ansible", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    image = caddy_image()
    if docker("image", "inspect", image, check=False).returncode != 0:
        docker("pull", image)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        os.chmod(tmp, 0o755)
        try:
            source_checks()
            host_checks(tmp)
            name = start(run, tmp, image)
            log_checks(name, planted())
            probe_checks(name, planted_paths())
            roll_checks(name)
        finally:
            names = docker("ps", "-aq", "--filter", f"name=^{run}-", check=False).stdout.split()
            if names:
                docker("rm", "-f", "-v", *names, check=False)
    failed = 0
    for number, name, problems in sorted(results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed or len(results) != 6:
        sys.exit(1)


if __name__ == "__main__":
    main()
