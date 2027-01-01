import json
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOCKERFILE = ROOT / "deploy" / "front" / "Dockerfile"
FRONT = ROOT / "deploy" / "front" / "Caddyfile"
PILOT = ROOT / "deploy" / "aws" / "Caddyfile.pilot.j2"
BUDGET = ROOT / "crates" / "fbx-budget" / "src" / "lib.rs"
UPSTREAM = "127.0.0.1:8080"
ORDER = b'{"client_id":1,"side":"buy","price":9900000,"lots":1,"tif":"gtc"}'
SITE = ":8081 {"


def fail(message):
    sys.exit(f"FAIL: {message}")


def retry_after_seconds():
    found = re.findall(r"^pub const RETRY_AFTER: Duration = ms\(([0-9_]+)\);$", BUDGET.read_text(), re.M)
    if len(found) != 1:
        fail(f"crates/fbx-budget/src/lib.rs defines RETRY_AFTER {len(found)} times, not once")
    millis = int(found[0].replace("_", ""))
    if millis % 1000:
        fail(f"RETRY_AFTER is {millis} ms, not whole seconds")
    return millis // 1000


def block(text, opener, where):
    lines = text.splitlines()
    starts = [n for n, line in enumerate(lines) if line.strip() == opener]
    if len(starts) != 1:
        fail(f"{where} has {len(starts)} '{opener}' blocks, not one")
    depth = 0
    for n in range(starts[0], len(lines)):
        depth += lines[n].count("{") - lines[n].count("}")
        if depth == 0:
            return "\n".join(line.strip() for line in lines[starts[0]:n + 1])
    fail(f"{where}: '{opener}' never closes")


def same_proxy_rules():
    front, pilot = FRONT.read_text(), PILOT.read_text()
    for opener in ["handle @api {", "handle_errors {"]:
        if block(front, opener, FRONT.name) != block(pilot, opener, PILOT.name):
            fail(f"deploy/front/Caddyfile and deploy/aws/Caddyfile.pilot.j2 differ in '{opener}'")
    for path, text in ((FRONT, front), (PILOT, pilot)):
        api = re.findall(r"(?m)^\s*@api path ([^\n]+)$", text)
        if len(api) != 1 or "/openapi.json" in api[0].split():
            fail(f"{path.name} must serve /openapi.json from the front's files")
        if not re.search(r"(?m)^\s*@[A-Za-z0-9_]+\s+method GET HEAD\s*$", text):
            fail(f"{path.name} has no GET and HEAD method matcher for the read retry")
        if len(re.findall(r"(?m)^\s*lb_try_duration 10s\s*$", text)) != 1:
            fail(f"{path.name} does not hold reads for up to 10s alone")
    print("PASS: the front and pilot Caddyfiles have the same API proxy, the same error answer and the same 10 s read retry")


def forwarded_for_is_the_fronts_view():
    image = re.findall(r"^COPY --from=caddy:(\d+)\.(\d+)\.\d+@sha256:[0-9a-f]{64} /usr/bin/caddy ", DOCKERFILE.read_text(), re.M)
    if len(image) != 1 or (int(image[0][0]), int(image[0][1])) < (2, 5):
        fail("deploy/front/Dockerfile must pin a Caddy from 2.5 on, which replaces a client's X-Forwarded-For unless trusted_proxies names the client")
    for path in (FRONT, PILOT):
        text = path.read_text()
        for pattern, what in (
            (r"(?m)^\s*(?:trusted_proxies|client_ip_headers)\b", "trusts a client's forwarding headers"),
            (r"(?im)^\s*(?:header_up|header_down|request_header|header)\b.*x-forwarded-for", "sets X-Forwarded-For itself"),
        ):
            if re.search(pattern, text):
                fail(f"{path.name} {what}; the exchange counts the last X-Forwarded-For entry as the front's own view of the client")
    print("PASS: the front replaces a client's X-Forwarded-For with the address it saw, so the last entry is the front's view")


def caddy_binary(into):
    if shutil.which("docker") is None:
        fail("docker is not installed; the check takes the pinned Caddy binary from its image")
    found = re.findall(r"^COPY --from=(caddy:\S+) /usr/bin/caddy ", DOCKERFILE.read_text(), re.M)
    if len(found) != 1:
        fail(f"deploy/front/Dockerfile copies Caddy {len(found)} times, not once")
    image = found[0]
    if "@sha256:" not in image:
        fail(f"{image} is not pinned to a digest")
    if subprocess.run(["docker", "image", "inspect", image], capture_output=True).returncode != 0:
        pulled = subprocess.run(["docker", "pull", image], capture_output=True, text=True, timeout=600)
        if pulled.returncode != 0:
            fail(f"docker pull {image}: {pulled.stderr[-500:]}")
    made = subprocess.run(["docker", "create", image], capture_output=True, text=True, timeout=120)
    if made.returncode != 0:
        fail(f"docker create {image}: {made.stderr[-500:]}")
    container = made.stdout.strip()
    try:
        copied = subprocess.run(["docker", "cp", f"{container}:/usr/bin/caddy", str(into)], capture_output=True, text=True, timeout=120)
        if copied.returncode != 0:
            fail(f"docker cp caddy: {copied.stderr[-500:]}")
    finally:
        subprocess.run(["docker", "rm", container], capture_output=True, timeout=120)
    return image


def read_request(conn):
    data = b""
    while b"\r\n\r\n" not in data:
        chunk = conn.recv(65536)
        if not chunk:
            return data.decode(errors="replace"), b""
        data += chunk
    head, _, body = data.partition(b"\r\n\r\n")
    length = 0
    for line in head.split(b"\r\n")[1:]:
        name, _, value = line.partition(b":")
        if name.strip().lower() == b"content-length":
            length = int(value.strip())
    while len(body) < length:
        chunk = conn.recv(65536)
        if not chunk:
            break
        body += chunk
    return head.split(b"\r\n")[0].decode(), body


class Upstream:
    """A stand-in exchange on a free loopback port: it refuses until `listen`, then reads each request and either answers 200 or closes without an answer."""

    def __init__(self, answer):
        self.answer = answer
        self.seen = []
        self.bodies = []
        self.socket = socket.socket()
        self.socket.bind(("127.0.0.1", 0))
        self.address = "127.0.0.1:%d" % self.socket.getsockname()[1]

    def listen(self):
        self.socket.listen(16)
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            try:
                conn, _ = self.socket.accept()
            except OSError:
                return
            line, body = read_request(conn)
            self.seen.append(line)
            self.bodies.append(body)
            if self.answer:
                conn.sendall(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}")
            conn.close()

    def close(self):
        self.socket.close()


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class Caddy:
    def __init__(self, binary, workdir, upstream):
        text = FRONT.read_text()
        if text.count(UPSTREAM) != 2 or text.count(SITE) != 1:
            fail(f"deploy/front/Caddyfile no longer names {UPSTREAM} twice and '{SITE}' once")
        self.port = free_port()
        config = workdir / f"Caddyfile-{self.port}"
        config.write_text(text.replace(SITE, f"http://127.0.0.1:{self.port} {{").replace(UPSTREAM, upstream)
                          .replace("/srv/site", f'"{FRONT.parent / "site"}"'))
        self.process = subprocess.Popen([str(binary), "run", "--config", str(config), "--adapter", "caddyfile"],
                                        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                fail(f"caddy exited {self.process.returncode}: {self.process.stderr.read()[-2000:]}")
            try:
                socket.create_connection(("127.0.0.1", self.port), 0.2).close()
                return
            except OSError:
                time.sleep(0.1)
        fail("caddy never listened")

    def ask(self, method, path, **headers):
        body = ORDER if method == "POST" else None
        request = urllib.request.Request(f"http://127.0.0.1:{self.port}{path}", data=body, method=method,
                                         headers={"content-type": "application/json", **headers})
        try:
            with urllib.request.urlopen(request, timeout=30) as r:
                return r.status, dict(r.headers), r.read()
        except urllib.error.HTTPError as e:
            return e.code, dict(e.headers), e.read()

    def stop(self):
        self.process.terminate()
        self.process.wait(30)


def lost(answer, wait, what):
    status, headers, body = answer
    try:
        parsed = json.loads(body)
    except ValueError:
        fail(f"{what}: {status} with a body that is not JSON: {body[:200]!r}")
    if status != 502 or parsed.get("code") != "upstream_lost" or parsed.get("outcome") != "unknown":
        fail(f"{what}: {status} {parsed}, not 502 upstream_lost with outcome unknown")
    if headers.get("Retry-After") != str(wait):
        fail(f"{what}: Retry-After {headers.get('Retry-After')!r}, not fbx-budget's RETRY_AFTER {wait}")
    if not headers.get("Content-Type", "").startswith("application/json"):
        fail(f"{what}: Content-Type {headers.get('Content-Type')!r}")


def cors(caddy, upstream):
    origin = "https://reader.example.test"
    public = ("/v1/markets", "/v1/live", "/v1/status", "/v1/ticker", "/v1/trades", "/v1/candles?interval=1h", "/v1/book", "/openapi.json", "/llms.txt",
              "/docs", "/docs/", "/docs/quickstart/", "/docs/docs.css")

    def ask(method, path, requested_method=None):
        headers = {"Origin": origin}
        if requested_method:
            headers.update({"Access-Control-Request-Method": requested_method,
                            "Access-Control-Request-Headers": "content-type"})
        status, headers, body = caddy.ask(method, path, **headers)
        return status, {k.lower(): v for k, v in headers.items() if k.lower().startswith("access-control-")}, body

    for method, path in [("GET", path) for path in public] + [("HEAD", "/v1/markets")]:
        status, headers, _ = ask(method, path)
        if status != 200 or headers != {"access-control-allow-origin": "*"}:
            fail(f"{method} {path} from another origin answered {status} with CORS headers {headers}")

    before = len(upstream.seen)
    for method, path in [("GET", path) for path in public] + [("HEAD", "/v1/markets")]:
        status, headers, body = ask("OPTIONS", path, method)
        methods = {method.strip() for method in headers.get("access-control-allow-methods", "").split(",")}
        allowed = headers.get("access-control-allow-headers", "").lower()
        if (status != 204 or body or headers.get("access-control-allow-origin") != "*"
                or methods != {"GET", "HEAD"} or allowed != "content-type" or "access-control-allow-credentials" in headers):
            fail(f"OPTIONS {path} for {method} answered {status} with CORS headers {headers}")
    if upstream.seen[before:]:
        fail(f"public preflights reached the exchange: {upstream.seen[before:]}")

    for method, path, requested in (("GET", "/v1/session", None), ("GET", "/v1/balance", None),
                                    ("GET", "/auth/sessions/whoami", None), ("POST", "/v1/orders", None),
                                    ("POST", "/v1/feedback", None), ("POST", "/v1/markets", None),
                                    ("OPTIONS", "/v1/session", "GET"), ("OPTIONS", "/v1/orders", "POST"),
                                    ("OPTIONS", "/v1/markets", "POST")):
        status, headers, _ = ask(method, path, requested)
        if headers:
            fail(f"{method} {path} for {requested or method} answered {status} with CORS headers {headers}")
    print("PASS: Caddy allows cross-origin public reads and answers their preflights without forwarding them")
    print("PASS: Caddy leaves account reads, writes and their preflights without CORS headers")


def main():
    wait = retry_after_seconds()
    same_proxy_rules()
    forwarded_for_is_the_fronts_view()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        binary = work / "caddy"
        image = caddy_binary(binary)
        print(f"caddy from {image}")
        policy = FRONT.parent / "cors.d"
        if policy.is_dir():
            shutil.copytree(policy, work / policy.name)

        down = Upstream(answer=True)
        caddy = Caddy(binary, work, down.address)
        try:
            status, headers, body = caddy.ask("GET", "/openapi.json")
            cache = headers.get("Cache-Control")
            matches = body == (FRONT.parent / "site" / "openapi.json").read_bytes()
            if (status, cache, matches) != (200, "no-cache", True):
                fail(f"/openapi.json while the exchange was down: status {status}, Cache-Control {cache!r}, static document matched: {matches}")
            print("PASS: the front serves the OpenAPI document while the exchange is down")
            for method, path in [("POST", "/v1/orders"), ("DELETE", "/v1/orders/7"), ("GET", "/v1/markets"), ("GET", "/auth/sessions/whoami")]:
                lost(caddy.ask(method, path), wait, f"{method} {path} to a closed port")
            if down.seen:
                fail(f"a closed port saw {down.seen}")
            print("PASS: an exchange that refuses the dial gets JSON 502 upstream_lost, outcome unknown, with Retry-After from the budget")
            timer = threading.Timer(2.5, down.listen)
            timer.start()
            before = time.monotonic()
            status, _, _ = caddy.ask("GET", "/v1/markets")
            elapsed = time.monotonic() - before
            timer.join()
            if status != 200 or down.seen != ["GET /v1/markets HTTP/1.1"] or elapsed < 2.4 or elapsed > 9:
                fail(f"a GET through a dial refused for 2.5 s got {status} after {elapsed:.2f} s and the exchange saw {down.seen}; want 200 after one request and a hold past 2 s")
            print("PASS: Caddy holds and retries a read past 2 s while the exchange restarts, and the exchange sees it once")
            cors(caddy, down)
        finally:
            caddy.stop()
            down.close()

        late = Upstream(answer=True)
        caddy = Caddy(binary, work, late.address)
        try:
            timer = threading.Timer(0.5, late.listen)
            timer.start()
            for method, path in [("POST", "/v1/orders"), ("DELETE", "/v1/orders/7")]:
                before = time.monotonic()
                answer = caddy.ask(method, path)
                elapsed = time.monotonic() - before
                lost(answer, wait, f"{method} {path} while the exchange is restarting")
                if elapsed > 1 or late.seen:
                    fail(f"a {method} {path} against a refused dial waited {elapsed:.2f} s or reached the exchange: {late.seen}; a non-idempotent write is never retried")
            timer.join()
            print("PASS: Caddy never holds or retries a write that is not idempotent while the exchange is down")
        finally:
            caddy.stop()
            late.close()

        closed = Upstream(answer=True)
        caddy = Caddy(binary, work, closed.address)
        try:
            before = time.monotonic()
            lost(caddy.ask("GET", "/v1/markets"), wait, "GET /v1/markets to a closed port for 10 s")
            elapsed = time.monotonic() - before
            if elapsed < 9.5 or elapsed > 15:
                fail(f"a GET to a closed port gave up after {elapsed:.2f} s, not at the 10 s bound")
            print("PASS: Caddy holds a read only up to 10 s, then answers 502 upstream_lost")
        finally:
            caddy.stop()
            closed.close()

        dropping = Upstream(answer=False)
        dropping.listen()
        caddy = Caddy(binary, work, dropping.address)
        try:
            for method, path in [("POST", "/v1/orders"), ("DELETE", "/v1/orders/7")]:
                before = len(dropping.seen)
                lost(caddy.ask(method, path), wait, f"{method} {path} whose answer is lost")
                sent = ORDER if method == "POST" else b""
                if dropping.bodies[before:] != [sent]:
                    fail(f"{method} {path} reached the exchange with the body {dropping.bodies[before:]}, not {[sent]}")
                if dropping.seen[before:] != [f"{method} {path} HTTP/1.1"]:
                    fail(f"{method} {path} reached the exchange as {dropping.seen[before:]}, not once")
            print("PASS: an order and a cancel whose answer is lost get 502 upstream_lost and reach the exchange exactly once")
            status, _, body = caddy.ask("GET", "/no-such-page")
            if status != 404 or b"upstream_lost" in body:
                fail(f"the page's own 404 became {status} {body[:200]!r}")
            print("PASS: the site's own 404 is not an exchange error")
        finally:
            caddy.stop()
            dropping.close()
    print("PASS: Caddy's answers for an exchange that is down (plan 1zg slice 1, C7)")


if __name__ == "__main__":
    main()
