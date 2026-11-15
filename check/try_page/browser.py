import email.utils
import http.client
import json
import socket
import ssl
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, "/check")
import fbx_request
from playwright.sync_api import expect, sync_playwright

BASE = "https://cert.fbatchex.com:8443"
GEN = "6f1c3e2a9b8d4f7e0a1b2c3d4e5f6071"
GEN_NEXT = "0123456789abcdef0123456789abcdef"
PAYLOAD = "<img src=x onerror=window.__ran=1>"
AHEAD_MS = 120_000
WINDOW_MS = 5_000
WAIT_MS = 20_000
WIDTH = 360
KEYS = {
    "retail-a": {"account": "1" * 32, "id": "a1" * 16, "scope": "trade", "secret": bytes(range(32)).hex()},
    "retail-b": {"account": "2" * 32, "id": "b2" * 16, "scope": "trade", "secret": bytes(range(32, 64)).hex()},
}
SECRETS = [k["secret"] for k in KEYS.values()]
ANSWERS = {
    ("GET", "/v1/balance"): {"BTC": {"available": 0}, "USDT": {"available": 0}, "note": PAYLOAD},
    ("POST", "/v1/faucet"): {"position": {"gen": GEN, "seq": 50}},
    ("POST", "/v1/orders"): {"order": 7, "position": {"gen": GEN, "seq": 51}},
    ("GET", "/v1/orders/open"): {"orders": [{"id": 7, "side": "buy", "price": 10500025, "lots": 3, "tif": "gtc"}]},
    ("DELETE", "/v1/orders/7"): {"position": {"gen": GEN, "seq": 52}},
    ("DELETE", "/v1/orders"): {"cancelled": 0},
}


def fail(message):
    sys.exit(f"FAIL: {message}")


class Front(http.client.HTTPSConnection):
    def connect(self):
        context = ssl.create_default_context()
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
        self.sock = context.wrap_socket(socket.create_connection(("127.0.0.1", 8443), 10), server_hostname="cert.fbatchex.com")


def front(path):
    connection = Front("cert.fbatchex.com", 8443, timeout=10)
    try:
        connection.request("GET", path)
        answer = connection.getresponse()
        return answer.status, {k.lower(): v for k, v in answer.getheaders()}, answer.read()
    finally:
        connection.close()


class Recorder:
    def __init__(self):
        self.lock = threading.Lock()
        self.signed = []
        self.refused = []
        self.leaks = []
        self.nonces = {}
        self.markets = 0
        self.generation = GEN
        self.stale = []

    def seat(self, key_id):
        return next((name for name, k in KEYS.items() if k["id"] == key_id), None)


RECORDER = Recorder()


class Upstream(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        return

    def date_time_string(self, timestamp=None):
        return email.utils.formatdate(time.time() + AHEAD_MS / 1000, usegmt=True)

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def handle_any(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        seen = self.path + "\n" + "\n".join(f"{k}: {v}" for k, v in self.headers.items()) + "\n" + body.decode(errors="replace")
        with RECORDER.lock:
            RECORDER.leaks += [s for s in SECRETS if s in seen]
        if self.command == "GET" and self.path == "/v1/markets":
            with RECORDER.lock:
                RECORDER.markets += 1
            return self.answer(200, {"market": "BTC/USDT", "generation": RECORDER.generation, "watermark": {"gen": RECORDER.generation, "seq": 41},
                                     "seal_interval_ms": 60_000, "tick": "0.01", "lot": "0.0001", "upstream": "recorder"})
        if not self.path.startswith("/v1/"):
            return self.answer(404, {"code": "not_found"})
        with RECORDER.lock:
            generation = RECORDER.generation
        if self.headers.get("fbx-generation") == GEN and generation != GEN:
            with RECORDER.lock:
                RECORDER.stale.append(f"{self.command} {self.path}")
            return self.answer(401, {"code": "generation", "message": "the request was signed for a generation that is not the newest"})
        why = self.check(body, generation)
        if why:
            with RECORDER.lock:
                RECORDER.refused.append(f"{self.command} {self.path}: {why}")
            return self.answer(401, {"code": "signature", "message": why})
        with RECORDER.lock:
            RECORDER.signed.append({"seat": RECORDER.seat(self.headers["fbx-key"]), "method": self.command,
                                    "target": self.path, "body": json.loads(body) if body else None})
        if self.command == "GET" and self.path == f"/v1/history?from_gen={GEN}&from_seq=1&limit=100":
            return self.answer(200, {"entries": [{"position": {"gen": GEN, "seq": 50}, "kind": "faucet", "body": {}}], "next": {"gen": GEN_NEXT, "seq": 51}})
        if self.command == "GET" and self.path.startswith("/v1/history?"):
            return self.answer(200, {"entries": [], "next": None})
        return self.answer(200, ANSWERS.get((self.command, self.path), {"unexpected": True}))

    def check(self, body, generation):
        h = self.headers
        seat = RECORDER.seat(h.get("fbx-key"))
        if seat is None:
            return f"unknown key {h.get('fbx-key')}"
        if h.get("fbx-generation") != generation:
            return f"generation {h.get('fbx-generation')}"
        try:
            timestamp, nonce = int(h["fbx-timestamp"]), int(h["fbx-nonce"])
        except (KeyError, ValueError):
            return "timestamp or nonce missing"
        skew = timestamp - (time.time() * 1000 + AHEAD_MS)
        if abs(skew) > WINDOW_MS:
            return f"timestamp {skew:.0f} ms from the server's clock"
        if not 1 <= nonce <= 2**53 - 1 or nonce <= RECORDER.nonces.get(seat, 0):
            return f"nonce {nonce} does not rise past {RECORDER.nonces.get(seat, 0)}"
        want = fbx_request.sign(bytes.fromhex(KEYS[seat]["secret"]), generation, timestamp, nonce, self.command, self.path, body)
        if h.get("fbx-signature") != want:
            return "signature does not match"
        RECORDER.nonces[seat] = nonce
        return None

    do_GET = do_POST = do_DELETE = do_PATCH = handle_any


def last_signed(n):
    deadline = time.monotonic() + WAIT_MS / 1000
    while time.monotonic() < deadline:
        with RECORDER.lock:
            if RECORDER.refused:
                fail(f"the recorder refused {RECORDER.refused}")
            if len(RECORDER.signed) >= n:
                return RECORDER.signed[n - 1]
        time.sleep(0.05)
    fail(f"request {n} never arrived signed; got {RECORDER.signed}")


def expect_request(n, seat, method, target, body=None):
    got = last_signed(n)
    if (got["seat"], got["method"], got["target"]) != (seat, method, target):
        fail(f"request {n} was {got}, not {seat} {method} {target}")
    if body is not None and got["body"] != body:
        fail(f"request {n}'s body was {got['body']}, not {body}")
    return got


def headers_ok(h, what):
    csp = h.get("content-security-policy", "")
    for part in ("default-src 'self'", "frame-ancestors 'none'", "form-action 'none'", "object-src 'none'", "base-uri 'none'"):
        if part not in csp:
            fail(f"{what} has no {part} in its CSP: {csp!r}")
    if h.get("x-content-type-options") != "nosniff" or h.get("referrer-policy") != "no-referrer" or h.get("cache-control") != "no-cache":
        fail(f"{what} lacks nosniff, no-referrer or no-cache: {dict(h)}")


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 8080), Upstream)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    console = []
    with sync_playwright() as p:
        browser = p.chromium.launch(args=["--host-resolver-rules=MAP cert.fbatchex.com 127.0.0.1"])
        ctx = browser.new_context(base_url=BASE, ignore_https_errors=True, viewport={"width": WIDTH, "height": 740}, is_mobile=True, has_touch=True)
        ctx.on("console", lambda m: console.append(f"{m.type}: {m.text}"))
        page = ctx.new_page()
        page.on("pageerror", lambda e: console.append(f"pageerror: {e}"))
        page.set_default_timeout(WAIT_MS)
        expect.set_options(timeout=WAIT_MS)

        status, headers, _ = front("/try")
        if status not in (301, 302, 307, 308) or not headers.get("location", "").endswith("/try/"):
            fail(f"/try answered {status} {headers.get('location')}, not a redirect to /try/")
        for name in ("try.js", "sign.js", "try.css"):
            status, headers, _ = front(f"/try/{name}")
            if status != 200:
                fail(f"/try/{name} answered {status}")
            headers_ok(headers, f"/try/{name}")
            if name.endswith(".js") and not headers.get("content-type", "").startswith("text/javascript"):
                fail(f"/try/{name} is served as {headers.get('content-type')}")
        status, _, body = front("/v1/markets")
        if status != 200 or json.loads(body).get("upstream") != "recorder":
            fail(f"/v1/markets did not reach 127.0.0.1:8080 through the front: {status}")
        print("PASS: the cert front serves /try/ and its files with the page's headers, redirects /try, and still proxies /v1/markets to the exchange's port")

        response = page.goto("/try/")
        if response is None or response.status != 200:
            fail(f"/try/ answered {response and response.status}")
        headers_ok({k.lower(): v for k, v in response.headers.items()}, "/try/")
        expect(page.locator("#markets")).to_be_visible()

        page.fill("#key-retail-a", json.dumps({**KEYS["retail-a"], "account": PAYLOAD}))
        page.click("#take-retail-a")
        expect(page.locator("#say")).to_contain_text("account")
        for seat, key in KEYS.items():
            page.fill(f"#key-{seat}", json.dumps(key))
            page.click(f"#take-{seat}")
            expect(page.locator(f"#seat-status-{seat}")).to_contain_text(key["account"][:8])
            if page.input_value(f"#key-{seat}") != "":
                fail(f"the {seat} paste box still holds the key line")
        if any(s in page.content() for s in SECRETS):
            fail("a secret is shown on the page")
        page.fill("#key-maker", json.dumps(KEYS["retail-a"]))
        page.click("#take-maker")
        expect(page.locator("#say")).to_contain_text("already")
        expect(page.locator("#seat-status-maker")).not_to_contain_text(KEYS["retail-a"]["account"][:8])

        page.click("#markets")
        expect(page.locator("#market-info")).to_contain_text(GEN)
        expect(page.locator("#offset")).to_contain_text("120")
        expect(page.locator("#countdown")).to_contain_text("s")

        n = 0
        page.click("#use-retail-a")
        expect(page.locator("#active")).to_contain_text("Retail A")
        page.click("#balance")
        n += 1
        expect_request(n, "retail-a", "GET", "/v1/balance")
        expect(page.locator("#log li").first).to_contain_text(PAYLOAD)
        if page.evaluate("() => [window.__ran === undefined, document.querySelectorAll('img').length]") != [True, 0]:
            fail("an HTML payload in an answer or a key line became markup")
        page.click("#faucet")
        n += 1
        expect_request(n, "retail-a", "POST", "/v1/faucet")

        page.click("#use-retail-b")
        expect(page.locator("#active")).to_contain_text("Retail B")
        page.click("#faucet")
        n += 1
        expect_request(n, "retail-b", "POST", "/v1/faucet")
        page.select_option("#side", "buy")
        page.select_option("#unit", "usdt")
        page.fill("#price", "105000.25")
        page.fill("#lots", "3")
        page.select_option("#tif", "gtc")
        page.click("#place")
        n += 1
        placed = expect_request(n, "retail-b", "POST", "/v1/orders")
        body = placed["body"]
        if {k: body.get(k) for k in ("side", "price", "lots", "tif")} != {"side": "buy", "price": 10_500_025, "lots": 3, "tif": "gtc"} or set(body) != {"client_id", "side", "price", "lots", "tif"} or not isinstance(body["client_id"], int):
            fail(f"the order went as {body}")
        page.fill("#price", "105000.255")
        page.click("#place")
        expect(page.locator("#say")).to_contain_text("price")
        page.click("#open")
        n += 1
        expect_request(n, "retail-b", "GET", "/v1/orders/open")
        page.fill("#cancel-id", "7")
        page.click("#cancel")
        n += 1
        expect_request(n, "retail-b", "DELETE", "/v1/orders/7")
        page.fill("#cancel-id", "../keys")
        page.click("#cancel")
        expect(page.locator("#say")).to_contain_text("order id")
        page.fill("#from-gen", GEN)
        page.fill("#from-seq", "1")
        page.fill("#limit", "100")
        page.click("#history")
        n += 1
        expect_request(n, "retail-b", "GET", f"/v1/history?from_gen={GEN}&from_seq=1&limit=100")
        page.click("#history-next")
        n += 1
        expect_request(n, "retail-b", "GET", f"/v1/history?from_gen={GEN_NEXT}&from_seq=51&limit=100")
        expect(page.locator("#history-next")).to_be_disabled()
        with RECORDER.lock:
            RECORDER.generation = GEN_NEXT
        page.click("#use-retail-a")
        page.click("#cancel-all")
        n += 1
        expect_request(n, "retail-a", "DELETE", "/v1/orders")
        with RECORDER.lock:
            stale = list(RECORDER.stale)
        if stale != ["DELETE /v1/orders"]:
            fail(f"after a new generation the page did not read markets and retry once: {stale}")

        expect(page.locator("#log li").first).to_contain_text("DELETE /v1/orders")
        expect(page.locator("#log li").first).to_contain_text("200")
        expect(page.locator("#log li").first).to_contain_text("cancelled")
        if page.evaluate("() => [window.__ran === undefined, document.querySelectorAll('img').length]") != [True, 0]:
            fail("an HTML payload became markup")
        print(f"PASS: at {WIDTH} px the page signs {n} requests for two seats as check/fbx_request.py would, with a phone clock 120 s behind the server's Date, pages history by its next, retries once on a new generation, and shows each status and answer as text")

        stored = page.evaluate("() => [localStorage.length, sessionStorage.length, document.cookie]")
        if stored != [0, 0, ""]:
            fail(f"the page stored something: {stored}")
        width = page.evaluate("() => document.documentElement.scrollWidth")
        if width > WIDTH:
            fail(f"the page scrolls sideways at {WIDTH} px: {width} px wide")
        with RECORDER.lock:
            leaks = list(RECORDER.leaks)
        if leaks or any(s in page.content() for s in SECRETS):
            fail("a secret was sent or shown")
        refused_load = "error: Failed to load resource: the server responded with a status of 401 ()"
        if console != [refused_load] * len(stale):
            fail(f"the console logged more than the browser's note of the one refused request: {console}")
        page.reload()
        expect(page.locator("#seat-status-retail-a")).not_to_contain_text(KEYS["retail-a"]["account"][:8])
        print("PASS: no secret is sent, shown or stored, a reload forgets every seat, nothing scrolls sideways and nothing else is logged")
        ctx.close()
        browser.close()
    server.shutdown()


if __name__ == "__main__":
    main()
