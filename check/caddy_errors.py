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
    print("PASS: the front and pilot Caddyfiles have the same API proxy and the same error answer")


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
        if text.count(UPSTREAM) != 1 or text.count(SITE) != 1:
            fail(f"deploy/front/Caddyfile no longer names {UPSTREAM} and '{SITE}' once each")
        self.port = free_port()
        config = workdir / f"Caddyfile-{self.port}"
        config.write_text(text.replace(SITE, f"http://127.0.0.1:{self.port} {{").replace(UPSTREAM, upstream))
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

    def ask(self, method, path):
        body = ORDER if method == "POST" else None
        request = urllib.request.Request(f"http://127.0.0.1:{self.port}{path}", data=body, method=method,
                                         headers={"content-type": "application/json"})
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


def main():
    wait = retry_after_seconds()
    same_proxy_rules()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        binary = work / "caddy"
        image = caddy_binary(binary)
        print(f"caddy from {image}")

        down = Upstream(answer=True)
        caddy = Caddy(binary, work, down.address)
        try:
            for method, path in [("POST", "/v1/orders"), ("DELETE", "/v1/orders/7"), ("GET", "/v1/markets"), ("GET", "/auth/sessions/whoami")]:
                lost(caddy.ask(method, path), wait, f"{method} {path} to a closed port")
            if down.seen:
                fail(f"a closed port saw {down.seen}")
            print("PASS: an exchange that refuses the dial gets JSON 502 upstream_lost, outcome unknown, with Retry-After from the budget")
            timer = threading.Timer(0.5, down.listen)
            timer.start()
            status, _, _ = caddy.ask("POST", "/v1/orders")
            timer.join()
            if down.bodies != [ORDER]:
                fail(f"a POST retried after a refused dial reached the exchange with the body {down.bodies}, not {[ORDER]}")
            if status != 200 or down.seen != ["POST /v1/orders HTTP/1.1"]:
                fail(f"a dial refused for 0.5 s: {status}, the exchange saw {down.seen}, not 200 after one request")
            print("PASS: Caddy retries a failed dial, which the exchange never saw, and the exchange sees the order once")
        finally:
            caddy.stop()
            down.close()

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
