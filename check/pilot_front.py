import hashlib
import http.client
import json
import os
import re
import secrets
import shutil
import socket
import sqlite3
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from datetime import datetime
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_compose

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"
AWS = DEPLOY / "aws"
KRATOS_IMAGE = "oryd/kratos@sha256:2a13bb8d362c7a7ae33bd7c0f5168aee46921f15c916a06346db91c06dc76643"
SOCAT_IMAGE = "alpine/socat@sha256:7f9a06753033f2b7de18edc2353f2c15153413d95a039163c6db270fc7a6c3b0"
KRATOS_DOMAIN = "pilot.example.test"
CADDY_DOMAIN = "pilot.localhost"
UNREACHABLE = "smtp-unreachable.invalid"
BOUND_S = 90
STUB_BODY = "fbx stub upstream"
ADMIN_PATHS = ["/auth/admin/identities", "/admin/identities", "/auth/admin/courier/messages"]
PAGE_HEADERS = {
    "content-security-policy": "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'",
    "x-content-type-options": "nosniff",
    "referrer-policy": "no-referrer",
}
HSTS = "max-age=31536000"
FLOW_MINUTES = 45
KRATOS_DSN = "sqlite:///var/lib/sqlite/kratos.sqlite?_fk=true&mode=rwc"
SITE = DEPLOY / "front" / "site"
SITE_PATHS = ["/", "/app.js", "/app.css", "/icon.svg", "/vendor/qrcode.js"]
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


def logs(name):
    r = docker("logs", name, check=False)
    return r.stdout + r.stderr


def address(name, network):
    return docker("inspect", "-f", f"{{{{(index .NetworkSettings.Networks \"{network}\").IPAddress}}}}", name).stdout.strip()


def until(what, probe):
    deadline = time.monotonic() + BOUND_S
    while True:
        got = probe()
        if got:
            return got
        if time.monotonic() > deadline:
            return None
        time.sleep(1)


def render(template, dest, domain):
    r = subprocess.run(["ansible", "all", "-i", "localhost,", "-c", "local", "-m", "ansible.builtin.template",
                        "-a", f"src={template} dest={dest} mode=0644", "-e", f"pilot_domain={domain}"],
                       capture_output=True, text=True, timeout=300, check=False)
    if r.returncode != 0:
        fail(f"ansible could not render {template.name}: {(r.stdout + r.stderr)[-800:]}")


def pilot_model(tmp):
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
        fail(f"the pilot's six compose files do not merge: {error}")
    return m


def http_json(method, url, body=None):
    req = urllib.request.Request(url, method=method, data=None if body is None else json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json", "Accept": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            return r.status, json.load(r), dict(r.headers)
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}"), dict(e.headers)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def kratos_checks(run, tmp, model):
    template = AWS / "kratos.pilot.yml.j2"
    names = [("2.1", "pilot_kratos_starts_without_dev_and_answers_on_the_https_origin"),
             ("2.2", "pilot_kratos_reads_smtp_only_from_its_secret_file"),
             ("2.6", "pilot_kratos_code_lives_as_long_as_the_verification_flow")]
    if not template.is_file():
        for number, name in names:
            check(number, name, [f"{template.relative_to(ROOT)} does not exist"])
        return
    etc = tmp / "kratos"
    shutil.copytree(DEPLOY / "kratos", etc)
    render(template, etc / "kratos.yml", KRATOS_DOMAIN)
    os.chmod(etc, 0o755)
    smtp_dir = tmp / "smtp"
    smtp_dir.mkdir()
    password = secrets.token_hex(16)
    smtp = smtp_dir / "kratos.smtp.yml"
    smtp.write_text(f"courier:\n  smtp:\n    connection_uri: smtp://check:{password}@{UNREACHABLE}:587/\n")
    os.chmod(smtp, 0o644)
    rendered = yaml.safe_load((etc / "kratos.yml").read_text())
    command = model["services"]["kratos"]["command"]
    network, name = f"{run}-kratos", f"{run}-kratos"
    store = tmp / "kratos-store"
    store.mkdir()
    os.chmod(store, 0o777)
    docker("network", "create", network)
    docker("run", "--name", f"{run}-kratos-migrate", "--network", "none", "--read-only", "--cap-drop", "ALL",
           "--security-opt", "no-new-privileges:true", "-e", f"DSN={KRATOS_DSN}", "-v", f"{store}:/var/lib/sqlite",
           KRATOS_IMAGE, "migrate", "sql", "--read-from-env", "--yes")
    docker("run", "-d", "--name", name, "--network", network, "--network-alias", "kratos-admin", "--read-only",
           "--tmpfs", "/tmp", "--cap-drop", "ALL", "--security-opt", "no-new-privileges:true",
           "-v", f"{store}:/var/lib/sqlite", "-e", f"DSN={KRATOS_DSN}", "-e", f"SECRETS_COOKIE={secrets.token_hex(32)}", "-e", f"SECRETS_CIPHER={secrets.token_hex(16)}",
           "-v", f"{etc}:/etc/kratos:ro", "-v", f"{smtp}:/run/fbx-secrets/kratos.smtp.yml:ro", KRATOS_IMAGE, *command)
    public = f"http://{address(name, network)}:4433"

    def ready():
        try:
            with urllib.request.urlopen(f"{public}/health/ready", timeout=5) as r:
                return r.status == 200
        except (urllib.error.URLError, OSError):
            return False

    problems = []
    if "--dev" in command:
        problems.append(f"the overlay runs kratos with --dev: {command}")
    if not until("kratos ready", ready):
        problems.append(f"kratos was not ready within {BOUND_S} s: {logs(name)[-1500:]}")
        check(*names[0], problems)
        check(*names[1], ["kratos never started"])
        check(*names[2], ["kratos never started"])
        return
    for key, want in (("serve.public.base_url", f"https://{KRATOS_DOMAIN}/auth/"),
                      ("selfservice.default_browser_return_url", f"https://{KRATOS_DOMAIN}/")):
        got = rendered
        for part in key.split("."):
            got = (got or {}).get(part)
        if got != want:
            problems.append(f"{key} is {got}, not {want}")
    if "127.0.0.1:8080" in (etc / "kratos.yml").read_text():
        problems.append("the rendered file still names http://127.0.0.1:8080")
    opener = urllib.request.build_opener(NoRedirect)
    try:
        opener.open(f"{public}/self-service/registration/browser", timeout=10)
        problems.append("the registration browser flow did not redirect")
    except urllib.error.HTTPError as e:
        location = e.headers.get("Location", "")
        if e.code != 303 or not location.startswith(f"https://{KRATOS_DOMAIN}/signup?flow="):
            problems.append(f"the registration browser flow answered {e.code} to {location!r}, not 303 to https://{KRATOS_DOMAIN}/signup")
    sender = ((rendered.get("courier") or {}).get("smtp") or {}).get("from_address")
    if sender != f"no-reply@{KRATOS_DOMAIN}":
        problems.append(f"the sender is {sender}, not no-reply@{KRATOS_DOMAIN}")
    check(*names[0], problems)

    problems = []
    if "connection_uri" in ((rendered.get("courier") or {}).get("smtp") or {}):
        problems.append("the main Kratos file holds courier.smtp.connection_uri")
    status, flow, _ = http_json("GET", f"{public}/self-service/registration/api")
    if status != 200:
        problems.append(f"the registration API flow answered {status}")
    else:
        status, _, _ = http_json("POST", f"{public}/self-service/registration?flow={flow['id']}",
                                 {"method": "password", "traits": {"email": f"check-{secrets.token_hex(4)}@{KRATOS_DOMAIN}"},
                                  "password": secrets.token_urlsafe(24)})
        if status != 200:
            problems.append(f"registration answered {status}")
        elif not until("courier tried the file's host", lambda: f"lookup {UNREACHABLE}" in logs(name)):
            problems.append(f"the courier never tried {UNREACHABLE} within {BOUND_S} s: {logs(name)[-1500:]}")
    if password in logs(name):
        problems.append("Kratos's log holds the SMTP password")
    check(*names[1], problems)
    check(*names[2], code_lifetimes(tmp, store))


def stored_minutes(db, table):
    rows = db.execute(f"SELECT issued_at, expires_at FROM {table}").fetchall()
    minutes = set()
    for issued, expires in rows:
        span = datetime.fromisoformat(str(expires)) - datetime.fromisoformat(str(issued))
        minutes.add(round(span.total_seconds() / 60, 3))
    return len(rows), minutes


def code_lifetimes(tmp, store):
    copy = tmp / "kratos-store-copy"
    shutil.copytree(store, copy)
    db = sqlite3.connect(copy / "kratos.sqlite")
    try:
        codes, code_minutes = stored_minutes(db, "identity_verification_codes")
        flows, flow_minutes = stored_minutes(db, "selfservice_verification_flows")
    except sqlite3.Error as e:
        return [f"Kratos's store could not be read: {e}"]
    finally:
        db.close()
    problems = []
    if codes == 0 or flows == 0:
        problems.append(f"the registration left {codes} verification codes and {flows} verification flows, so nothing was measured")
    if flow_minutes != {FLOW_MINUTES}:
        problems.append(f"the verification flows live {sorted(flow_minutes)} minutes, not {FLOW_MINUTES}")
    if code_minutes != {FLOW_MINUTES}:
        problems.append(f"the emailed codes live {sorted(code_minutes)} minutes, not the flow's {FLOW_MINUTES}")
    return problems


class Stub:
    def __init__(self, run):
        self.name = f"{run}-stub"

    def seen(self):
        return [line for line in logs(self.name).splitlines() if line.startswith(("GET ", "POST ", "HEAD "))]


def fetch(ip, port, path, tls=None, extra=""):
    raw = socket.create_connection((ip, port), timeout=10)
    sock = tls.wrap_socket(raw, server_hostname=CADDY_DOMAIN) if tls else raw
    sock.sendall(f"GET {path} HTTP/1.1\r\nHost: {CADDY_DOMAIN}\r\n{extra}Connection: close\r\n\r\n".encode())
    response = http.client.HTTPResponse(sock)
    response.begin()
    body = response.read().decode(errors="replace")
    headers = {k.lower(): v for k, v in response.getheaders()}
    sock.close()
    return response.status, headers, body


def fingerprinted(index):
    return re.sub(r'((?:href|src)="/([^"?#]+))"',
                  lambda m: f'{m.group(1)}?v={hashlib.sha256((SITE / m.group(2)).read_bytes()).hexdigest()}"', index)


def caddy_checks(run, tmp, front_image, model):
    names = [("2.3", "pilot_caddy_serves_page_and_sends_v1_and_auth_to_the_exchange"),
             ("2.4", "pilot_caddy_sends_hsts_and_page_headers"),
             ("2.5", "pilot_caddy_refuses_admin_paths")]
    caddyfile = tmp / "Caddyfile.pilot"
    render(AWS / "Caddyfile.pilot.j2", caddyfile, CADDY_DOMAIN)
    network, net, front = f"{run}-front", f"{run}-net", f"{run}-caddy"
    stub = Stub(run)
    docker("network", "create", network)
    docker("run", "-d", "--name", net, "--network", network, "--user", "65532:65532", "--cap-drop", "ALL",
           "--security-opt", "no-new-privileges:true", "--read-only", "--entrypoint", "sleep", front_image, "infinity")
    script = tmp / "stub.sh"
    script.write_text("read -r line\necho \"$line\" >&2\n"
                      f"printf 'HTTP/1.1 200 OK\\r\\nContent-Type: text/plain\\r\\nContent-Length: {len(STUB_BODY)}\\r\\n"
                      f"Connection: close\\r\\n\\r\\n{STUB_BODY}'\n")
    os.chmod(script, 0o755)
    docker("run", "-d", "--name", stub.name, "--network", f"container:{net}", "--user", "65534:65534", "--cap-drop", "ALL",
           "--security-opt", "no-new-privileges:true", "--read-only", "-v", f"{script}:/stub.sh:ro", SOCAT_IMAGE,
           "TCP-LISTEN:8080,bind=127.0.0.1,fork,reuseaddr", "SYSTEM:sh /stub.sh")
    host_dirs = []
    for volume in model["services"]["front"].get("volumes", []):
        if volume.get("type") != "bind" or not volume["source"].startswith("/opt/") or volume["target"] in ("/data", "/config"):
            continue
        local = tmp / f"front-{len(host_dirs)}"
        local.mkdir()
        os.chmod(local, 0o777)
        host_dirs += ["-v", f"{local}:{volume['target']}"]
    docker("run", "-d", "--name", front, "--network", f"container:{net}", "--cap-drop", "ALL",
           "--security-opt", "no-new-privileges:true", "--read-only", "--tmpfs", "/data:uid=65532", "--tmpfs", "/config:uid=65532",
           "-v", f"{caddyfile}:/etc/caddy/Caddyfile:ro", *host_dirs, front_image)
    ip = address(net, network)

    def root_cert():
        r = docker("exec", front, "cat", "/data/caddy/pki/authorities/local/root.crt", check=False)
        return r.stdout if r.returncode == 0 and "BEGIN CERTIFICATE" in r.stdout else None

    def https_up(tls):
        try:
            fetch(ip, 8443, "/", tls)
            return True
        except (OSError, ssl.SSLError, http.client.HTTPException):
            return False

    pem = until("caddy's local CA", root_cert)
    tls = None
    if pem is not None:
        tls = ssl.create_default_context(cadata=pem)
        if not until("caddy serves https", lambda: https_up(tls)):
            tls = None
    if tls is None:
        why = f"Caddy did not serve https://{CADDY_DOMAIN} within {BOUND_S} s: {logs(front)[-1500:]}"
        for number, name in names:
            check(number, name, [why])
        return
    index = fingerprinted((SITE / "index.html").read_text())
    pages = {path: fetch(ip, 8443, path, tls) for path in [*SITE_PATHS, "/v1/markets", "/auth/self-service/login/browser", *ADMIN_PATHS]}
    plain = fetch(ip, 8000, "/v1/markets")
    etag = pages["/app.css"][1].get("etag", "")
    again = fetch(ip, 8443, "/app.css", tls, f"If-None-Match: {etag}\r\n")
    missing = fetch(ip, 8443, "/missing.css", tls)

    problems = []
    status, _, body = pages["/"]
    if status != 200 or body != index:
        problems.append(f"/ answered {status} with {body[:60]!r}, not the page's index.html naming each file as ?v=<its sha256>")
    if pages["/app.js"][0] != 200 or STUB_BODY in pages["/app.js"][2]:
        problems.append("/app.js is not served from /srv/site")
    for path in ("/v1/markets", "/auth/self-service/login/browser"):
        status, _, body = pages[path]
        if status != 200 or body != STUB_BODY:
            problems.append(f"{path} answered {status} {body[:60]!r}, not the exchange's stub")
    sent = stub.seen()
    for path in ("/", "/app.js"):
        if any(line.split()[1] == path for line in sent):
            problems.append(f"{path} reached the exchange")
    check(*names[0], problems)

    problems = []
    for path in ("/", "/v1/markets"):
        if pages[path][1].get("strict-transport-security") != HSTS:
            problems.append(f"{path} has Strict-Transport-Security {pages[path][1].get('strict-transport-security')!r}, not {HSTS!r}")
    for key, want in PAGE_HEADERS.items():
        if pages["/"][1].get(key) != want:
            problems.append(f"/ has {key} {pages['/'][1].get(key)!r}, not {want!r}")
    for path in SITE_PATHS:
        if pages[path][1].get("cache-control") != "no-cache":
            problems.append(f"{path} has Cache-Control {pages[path][1].get('cache-control')!r}, not 'no-cache'")
    if not etag or (again[0], again[1].get("cache-control")) != (304, "no-cache"):
        problems.append(f"/app.css asked again with its ETag {etag!r} answered {again[0]} with Cache-Control "
                        f"{again[1].get('cache-control')!r}, not 304 with 'no-cache'")
    if (missing[0], missing[1].get("cache-control")) != (404, "no-cache"):
        problems.append(f"/missing.css answered {missing[0]} with Cache-Control {missing[1].get('cache-control')!r}, not 404 with 'no-cache'")
    for path in ("/v1/markets", "/auth/self-service/login/browser"):
        control = pages[path][1].get("cache-control")
        print(f"2.4 {path} through the pilot Caddy carries Cache-Control {control!r}, the exchange stub's own (none)")
        if control is not None:
            problems.append(f"{path} gained Cache-Control {control!r} from Caddy; the exchange's answers keep their own")
    status, headers, _ = plain
    if status != 308 or headers.get("location") != f"https://{CADDY_DOMAIN}/v1/markets":
        problems.append(f"http://{CADDY_DOMAIN}/v1/markets answered {status} to {headers.get('location')!r}, not 308 to https")
    check(*names[1], problems)

    problems = []
    for path in ADMIN_PATHS:
        if pages[path][0] != 404:
            problems.append(f"{path} answered {pages[path][0]}, not 404")
        if any(line.split()[1] == path for line in sent):
            problems.append(f"{path} reached the exchange")
    check(*names[2], problems)


def build_front(run):
    tag = run
    env = {**os.environ, "FBX_TAG": tag, "FBX_ENVIRONMENT": "local", "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid())}
    r = subprocess.run(["docker", "compose", "-p", run, "-f", str(DEPLOY / "compose.yaml"), "build", "-q", "front"],
                       env=env, capture_output=True, text=True, timeout=2400, check=False)
    if r.returncode != 0:
        fail(f"the front image did not build: {r.stderr[-1500:]}")
    return f"fbx-front:{tag}"


def main():
    for tool in ("docker", "ansible", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    image = None
    try:
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            os.chmod(tmp, 0o755)
            model = pilot_model(tmp)
            kratos_checks(run, tmp, model)
            image = build_front(run)
            caddy_checks(run, tmp, image, model)
    finally:
        names = docker("ps", "-aq", "--filter", f"name=^{run}-", check=False).stdout.split()
        if names:
            docker("rm", "-f", "-v", *names, check=False)
        for network in (f"{run}-kratos", f"{run}-front"):
            docker("network", "rm", network, check=False)
        if image:
            docker("image", "rm", image, check=False)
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
