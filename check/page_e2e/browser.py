import base64
import calendar
import csv
import hashlib
import hmac
import io
import json
import os
import re
import secrets
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

from pathlib import Path

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import waits
import clients
import routes

BASE = "http://127.0.0.1:8080"
MAIL = "http://127.0.0.1:8025"
CSP = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'"
WAIT_MS = 30_000
FORCE_IDS = """
(() => {
  const real = crypto.getRandomValues.bind(crypto);
  window.__forcedIds = [];
  crypto.getRandomValues = (array) => {
    if (window.__forcedIds.length && array instanceof Uint32Array && array.length === 2) {
      const id = window.__forcedIds.shift();
      array[0] = Math.floor(id / 4294967296);
      array[1] = id % 4294967296;
      return array;
    }
    return real(array);
  };
  const realFetch = window.fetch.bind(window);
  window.__hold = null;
  window.__held = 0;
  window.__consumed = 0;
  window.__gate = null;
  window.__release = () => {};
  window.__holdKind = (kind) => {
    window.__hold = kind;
    window.__held = 0;
    window.__consumed = 0;
    window.__gate = new Promise((done) => { window.__release = done; });
  };
  window.__holdSend = null;
  window.__sendHeld = 0;
  window.__sendConsumed = 0;
  window.__sendGate = null;
  window.__releaseSend = () => {};
  window.__holdSendKind = (kind) => {
    window.__holdSend = kind;
    window.__sendHeld = 0;
    window.__sendConsumed = 0;
    window.__sendGate = new Promise((done) => { window.__releaseSend = done; });
  };
  const onLoad = sessionStorage.getItem("__holdSendOnLoad");
  if (onLoad) {
    sessionStorage.removeItem("__holdSendOnLoad");
    window.__holdSendKind(onLoad);
  }
  window.fetch = async (...args) => {
    const url = String(args[0]);
    const method = ((args[1] && args[1].method) || "GET").toUpperCase();
    const kind = url.includes("/v1/page-error") ? null : url.includes("/v1/history") ? "history" : url.includes("/v1/session") ? "session" : url.includes("/self-service/logout/browser") ? "logout" : method !== "GET" ? "write" : url.endsWith("/v1/keys") ? "keys" : null;
    if (kind && window.__holdSend === kind) {
      window.__holdSend = null;
      window.__sendHeld += 1;
      await window.__sendGate;
      const sent = await realFetch(...args);
      const read = sent.text.bind(sent);
      sent.text = async () => {
        const text = await read();
        window.__sendConsumed += 1;
        return text;
      };
      return sent;
    }
    const gate = kind && window.__hold === kind ? window.__gate : null;
    const answer = await realFetch(...args);
    if (!gate) return answer;
    const body = await answer.text();
    window.__held += 1;
    await gate;
    const copy = new Response(body, { status: answer.status, statusText: answer.statusText, headers: answer.headers });
    const read = copy.text.bind(copy);
    copy.text = async () => {
      const text = await read();
      window.__consumed += 1;
      return text;
    };
    return copy;
  };
  window.__restored = null;
  window.addEventListener("pageshow", (e) => { window.__restored = e.persisted; });
})();
"""
SCRIPT = "<img src=x onerror=window.__pwned=1>"
CSP_WATCH = """
(() => {
  document.addEventListener("securitypolicyviolation", (e) => window.fbxCspViolation(`${e.violatedDirective} ${e.blockedURI} ${location.pathname}`));
})();
"""
TARGET_PX = 44
NARROW_PX = (360, 320)
WIDTHS = ((360, 740), (1280, 800))
FOCUS_PX = "2px"
MOTION_FAST = "0.12s"
PRODUCT = "FbatchEx"
ICON_PX = (16, 32, 180)
ICON_COLOURS = ("#14171C", "#FFFFFF", "#78AEFF", "#FF9F5A")
ICON_DRAW = """
async ([href, sizes]) => {
  const img = new Image();
  img.src = href;
  await img.decode();
  return sizes.map((n) => {
    const c = document.createElement("canvas");
    c.width = n;
    c.height = n;
    const x = c.getContext("2d");
    x.drawImage(img, 0, 0, n, n);
    const d = x.getImageData(0, 0, n, n).data;
    const seen = new Set();
    for (let i = 0; i < d.length; i += 4) {
      if (d[i + 3] === 255) seen.add("#" + [d[i], d[i + 1], d[i + 2]].map((v) => v.toString(16).padStart(2, "0")).join("").toUpperCase());
    }
    return [n, [...seen]];
  });
}
"""
TARGET_MIN_PX = 24
CONTROLS = """
() => [...document.querySelectorAll("button, input, select, textarea, summary, a[href]")]
  .filter((e) => e.checkVisibility())
  .map((e) => { const r = e.getBoundingClientRect(); return { what: `${e.tagName.toLowerCase()} ${(e.textContent || e.id || e.name || "").trim().slice(0, 40)}`, small: ["checkbox", "radio"].includes(e.type), w: r.width, h: r.height }; })
"""
AA = {"text": 4.5, "large text": 3.0, "border": 3.0, "focus": 3.0}
RENDERED = """
async ([required, focusOnly]) => {
  await Promise.all(document.getAnimations().map((a) => a.finished.catch(() => null)));
  const parse = (c) => {
    const m = /^rgba?\\(([^)]+)\\)$/.exec(c);
    if (!m) return null;
    const p = m[1].split(/[\\s,\\/]+/).filter(Boolean).map(Number);
    return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1];
  };
  const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3])).concat([1]);
  const lin = (v) => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
  const lum = (c) => 0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2]);
  const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
  const hex = (c) => "#" + c.slice(0, 3).map((v) => Math.round(v).toString(16).padStart(2, "0")).join("").toUpperCase();
  const fields = (e) => ["INPUT", "SELECT", "TEXTAREA"].includes(e.tagName) && !["checkbox", "radio", "hidden"].includes(e.type);
  const name = (e) => `${e.tagName.toLowerCase()}${e.id ? "#" + e.id : ""}${fields(e) ? "" : " " + JSON.stringify((e.textContent || "").trim().slice(0, 40))}`;
  const problems = [], readings = [], exempt = [], marked = new Map(required.map((s) => [s, 0]));
  function behind(e, where) {
    const layers = [];
    for (let n = e; n; n = n.parentElement) {
      const cs = getComputedStyle(n);
      if (cs.backgroundImage !== "none") problems.push(`${where}: ${n.tagName.toLowerCase()} has a background image the check cannot read`);
      if (Number(cs.opacity) < 1) problems.push(`${where}: ${n.tagName.toLowerCase()} has opacity ${cs.opacity}`);
      const c = parse(cs.backgroundColor);
      if (!c) { problems.push(`${where}: background ${cs.backgroundColor} is not rgb`); return null; }
      if (c[3] > 0) layers.push(c);
      if (c[3] === 1) break;
    }
    if (!layers.length || layers[layers.length - 1][3] !== 1) { problems.push(`${where}: no opaque background behind it`); return null; }
    let bg = layers.pop();
    while (layers.length) bg = over(layers.pop(), bg);
    return bg;
  }
  function read(e, kind, colour, back) {
    const where = name(e);
    const bg = behind(back, where);
    const c = parse(colour);
    if (!bg) return;
    if (!c) { problems.push(`${where}: colour ${colour} is not rgb`); return; }
    const fg = over(c, bg);
    readings.push({ what: where, kind, fg: hex(fg), bg: hex(bg), ratio: ratio(fg, bg) });
    for (const s of required) if (e.matches(s)) marked.set(s, marked.get(s) + 1);
  }
  if (focusOnly) {
    const e = document.activeElement;
    if (!e || e === document.body) return { problems: ["nothing has focus"], readings, exempt, missing: [] };
    const cs = getComputedStyle(e);
    if (cs.outlineStyle === "none" || parseFloat(cs.outlineWidth) === 0) problems.push(`${name(e)}: focused with no outline`);
    else read(e, "focus", cs.outlineColor, e.parentElement);
    return { problems, readings, exempt, missing: [] };
  }
  for (const e of document.body.querySelectorAll("*")) {
    if (!e.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
    if (e.closest("svg")) continue;
    const own = [...e.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
    if (e.matches(":disabled") || e.closest(":disabled")) {
      if (own || fields(e)) exempt.push(name(e));
      continue;
    }
    const cs = getComputedStyle(e);
    if (own || fields(e)) {
      const px = parseFloat(cs.fontSize), weight = Number(cs.fontWeight);
      read(e, px >= 24 || (px >= 18.66 && weight >= 700) ? "large text" : "text", cs.color, e);
    }
    if ((fields(e) || e.tagName === "BUTTON") && cs.borderTopStyle !== "none" && parseFloat(cs.borderTopWidth) > 0) {
      read(e, "border", cs.borderTopColor, e.parentElement);
    }
  }
  return { problems, readings, exempt, missing: [...marked].filter(([, n]) => n === 0).map(([s]) => s) };
}
"""
MARK_FILLS = """
() => [getComputedStyle(document.body).color, getComputedStyle(document.body).backgroundColor,
  [...document.querySelectorAll(".wordmark rect, .wordmark path")].map((e) => getComputedStyle(e).fill),
  [...document.querySelectorAll("input")].map((e) => [getComputedStyle(e).color, getComputedStyle(e).backgroundColor])]
"""
PRINT_INK = "rgb(0, 0, 0)"
PRINT_PAPER = "rgb(255, 255, 255)"
HEADER_CAPS_PX = (20, 24)
LOGO_DRAW = """
async ([href, cap, boxes, w, h]) => {
  const img = new Image();
  img.src = href;
  await img.decode();
  const s = cap / 24;
  const c = document.createElement("canvas");
  c.width = Math.ceil(w * s) + 1;
  c.height = Math.ceil(h * s) + 1;
  const x = c.getContext("2d");
  x.drawImage(img, 0, 0, w * s, h * s);
  const d = x.getImageData(0, 0, c.width, c.height).data;
  return boxes.map(([x0, y0, x1, y1]) => {
    let lo = 255, hi = 0;
    for (let py = Math.floor(y0 * s); py < Math.ceil(y1 * s); py += 1) {
      for (let px = Math.floor(x0 * s); px < Math.ceil(x1 * s); px += 1) {
        const a = d[(py * c.width + px) * 4 + 3];
        lo = Math.min(lo, a);
        hi = Math.max(hi, a);
      }
    }
    return [lo, hi];
  });
}
"""
HISTORY = re.compile(r".*/v1/history\?.*")
STATUS = re.compile(r".*/v1/status$")


def fail(message):
    print(f"FAIL: {message}", flush=True)
    sys.exit(1)


def passed(message):
    print(f"PASS: {message}", flush=True)


def call(method, path, body=None, headers=None):
    data = None if body is None else body
    req = urllib.request.Request(BASE + path, data=data, method=method, headers=headers or {})
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null")


def retry_budget():
    try:
        return int(os.environ["FBX_RETRY_TRIES"]), float(os.environ["FBX_RETRY_AFTER_S"])
    except (KeyError, ValueError) as e:
        fail(f"page_e2e.py passes FBX_RETRY_TRIES and FBX_RETRY_AFTER_S from fbx-budget: {e!r}")


def asked(method, path, body=None, headers=None):
    tries, wait = retry_budget()
    status, answer, _ = clients.until_answered(lambda: (*call(method, path, body, headers), {}), tries, wait)
    return status, answer


def signed(key, method, target, body=None):
    tries, wait = retry_budget()
    status, answer, _ = clients.until_answered(lambda: (*signed_once(key, method, target, body), {}), tries, wait)
    return status, answer


def signed_once(key, method, target, body=None):
    raw = b"" if body is None else json.dumps(body).encode()
    status, markets = asked("GET", "/v1/markets")
    if status != 200:
        fail(f"/v1/markets answered {status}: {markets}")
    generation = markets["generation"]
    nonce = time.time_ns() // 1000
    timestamp = nonce // 1000
    message = "\n".join([generation, str(timestamp), str(nonce), method, target, hashlib.sha256(raw).hexdigest()])
    signature = hmac.new(bytes.fromhex(key["secret"]), message.encode(), hashlib.sha256).hexdigest()
    headers = {"fbx-key": key["id"], "fbx-generation": generation, "fbx-timestamp": str(timestamp),
               "fbx-nonce": str(nonce), "fbx-signature": signature}
    if body is not None:
        headers["Content-Type"] = "application/json"
    return call(method, target, raw or None, headers)


def ready():
    deadline = time.monotonic() + 300
    last = "no answer"
    while time.monotonic() < deadline:
        try:
            markets, m = call("GET", "/v1/markets")
            whoami, _ = call("GET", "/auth/sessions/whoami")
            if markets == 200 and whoami == 401:
                return
            last = f"/v1/markets {markets} {json.dumps(m)[:300]}, whoami {whoami}"
        except (OSError, urllib.error.URLError) as e:
            last = f"{type(e).__name__}: {e}"
        time.sleep(1)
    fail(f"the front did not answer /v1/markets 200 and Kratos /auth/sessions/whoami 401 within 300 s; last: {last}")


def totp(secret, step):
    key = base64.b32decode(secret.upper() + "=" * (-len(secret) % 8))
    digest = hmac.new(key, struct.pack(">Q", step), hashlib.sha1).digest()
    offset = digest[-1] & 0x0F
    return f"{(struct.unpack('>I', digest[offset:offset + 4])[0] & 0x7FFFFFFF) % 1_000_000:06d}"


def step_after(after):
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        now = time.time()
        if now // 30 > after and now % 30 <= 20:
            return int(now // 30)
        time.sleep(0.5)
    fail("no TOTP step after the last one within 90 s")


def wrong_code(secret):
    now = int(time.time() // 30)
    near = {totp(secret, s) for s in range(now - 2, now + 3)}
    return next(c for c in ("000000", "111111", "222222", "333333") if c not in near)


def mail_codes(to, count):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        q = urllib.request.quote("to:" + to)
        with urllib.request.urlopen(f"{MAIL}/api/v1/search?query={q}", timeout=30) as r:
            found = sorted(json.loads(r.read())["messages"], key=lambda m: m["Created"])
        if len(found) >= count:
            time.sleep(2)
            with urllib.request.urlopen(f"{MAIL}/api/v1/search?query={q}", timeout=30) as r:
                again = sorted(json.loads(r.read())["messages"], key=lambda m: m["Created"])
            if len(again) != count:
                seen = []
                for m in again:
                    with urllib.request.urlopen(f"{MAIL}/api/v1/message/{m['ID']}", timeout=30) as r:
                        text = json.loads(r.read())["Text"]
                    seen.append((m["Created"], m["Subject"], re.findall(r"\b\d{6}\b", text)))
                fail(f"{to} got {len(again)} emails, not exactly {count}: {seen}")
            found = again
            codes = []
            for m in found:
                with urllib.request.urlopen(f"{MAIL}/api/v1/message/{m['ID']}", timeout=30) as r:
                    text = json.loads(r.read())["Text"]
                code = re.search(r"\b(\d{6})\b", text)
                if not code:
                    fail(f"an email to {to} carries no six-digit code")
                codes.append(code.group(1))
            return codes
        time.sleep(0.5)
    fail(f"{to} did not get {count} email(s) within 60 s")


def usdt(micros):
    micros = int(micros)
    return f"{micros // 1_000_000}.{micros % 1_000_000:06d}"


def btc(sats):
    sats = int(sats)
    return f"{sats // 100_000_000}.{sats % 100_000_000:08d}"


def price(ticks):
    return f"{ticks // 100}.{ticks % 100:02d}"


def size(lots):
    return btc(lots * 10_000)


def fill_text(body):
    return (f"Fill of order {body['order']}: {size(body['lots'])} BTC at {price(body['price'])} USDT, "
            f"fee {usdt(body['fee'])} USDT")


WATCHED = []


class Run:
    def __init__(self, browser, seller):
        self.browser = browser
        self.seller = seller
        self.requests = []
        self.answers = []
        self.timeline = {}
        self.console = []
        self.csp = []
        WATCHED[:] = [self]

    def sent(self, r):
        self.requests.append(r)
        self.timeline[id(r)] = {"method": r.method, "path": r.url.removeprefix(BASE), "at": time.monotonic(), "status": None, "finished": None, "done": None, "error": None}

    def answered(self, r):
        self.answers.append((r.request.method, r.request.url, r.status, r.headers.get("cache-control")))
        record = self.timeline.get(id(r.request))
        if record is not None:
            record["status"], record["done"] = r.status, time.monotonic()

    def finished(self, r):
        record = self.timeline.get(id(r))
        if record is not None:
            record["finished"] = time.monotonic()

    def failed(self, r):
        record = self.timeline.get(id(r))
        if record is not None:
            record["error"], record["done"] = r.failure or "failed", time.monotonic()

    def violated(self, report):
        self.csp.append(report)

    def close(self, ctx):
        for page in ctx.pages:
            page.evaluate("0")
        ctx.close()

    def context(self, **options):
        ctx = self.browser.new_context(base_url=BASE, **options)
        ctx.expose_function("fbxCspViolation", self.violated)
        ctx.add_init_script(CSP_WATCH)
        ctx.add_init_script(FORCE_IDS)
        ctx.on("request", self.sent)
        ctx.on("response", self.answered)
        ctx.on("requestfinished", self.finished)
        ctx.on("requestfailed", self.failed)
        ctx.on("console", lambda m: self.console.append(m.text))
        page = ctx.new_page()
        page.set_default_timeout(WAIT_MS)
        expect.set_options(timeout=WAIT_MS)
        return ctx, page


def heading(page, name):
    expect(page.get_by_role("heading", name=name, exact=True)).to_be_visible()


SIGN_UP_LINES = {"invited": "Sign-up is by invitation for now. Use the exact address you were invited with.",
                 "open": "Anyone can sign up with an email address."}
SIGN_UP_FACTS = {"invited": "By invitation for now. To ask for an invitation, use Send feedback and include your email address.",
                 "open": "Open to anyone with an email address."}
DISCLOSURE = [
    "You need an authenticator app before you start: any app that makes 6-digit codes works.",
    "Your sign-in details are kept apart from the trading records and cannot be rebuilt from them.",
    "If you lose your password, this account cannot be recovered yet; use Send feedback on the sign-in page to tell us. Once signed in, you can change your password on this page.",
    "If you lose your authenticator after your account opens, you can only get a new account.",
    "If you ask for a fresh account instead, the old account and its faucet balance are lost.",
    "A session lasts 24 hours; then you sign in again.",
]


def sign_up_fact(page, mode):
    facts = page.get_by_role("list", name="Good to know", exact=True).get_by_role("listitem")
    expect(facts.filter(has=page.get_by_text("Sign-up", exact=True)).locator("span")).to_have_text(SIGN_UP_FACTS[mode])


def sign_up_line(page, words):
    expect(page.get_by_role("note", name="Before you sign up").locator("p").first).to_have_text(words)


def disclosure_before_the_form(page):
    note = page.get_by_role("note", name="Before you sign up")
    expect(note).to_be_visible()
    status, markets = asked("GET", "/v1/markets")
    if status != 200 or markets.get("sign_up") not in SIGN_UP_LINES:
        fail(f"/v1/markets answered {status} with sign_up {markets.get('sign_up')!r}, not one of {sorted(SIGN_UP_LINES)}")
    sign_up_line(page, SIGN_UP_LINES[markets["sign_up"]])
    for line in DISCLOSURE:
        expect(note.get_by_text(line, exact=True)).to_be_visible()
    if note.bounding_box()["y"] >= page.get_by_label("Email").bounding_box()["y"]:
        fail("the recovery limit is shown below the registration form, not before it")


def sign_up(page, email, password):
    page.goto("/")
    heading(page, "Sign in")
    page.get_by_role("button", name="Create an account").click()
    heading(page, "Sign up")
    disclosure_before_the_form(page)
    page.get_by_label("Email").fill(email)
    page.get_by_label("Password").fill(password)
    page.get_by_role("button", name="Sign up").click()
    heading(page, "Verify your email")


def verify(page, code):
    page.get_by_label("Code").fill(code)
    page.get_by_role("button", name="Verify").click()
    heading(page, "Sign in")


def sign_in(page, email, password):
    heading(page, "Sign in")
    page.get_by_label("Email").fill(email)
    page.get_by_label("Password").fill(password)
    page.get_by_role("button", name="Sign in").click()


def second_factor(page, secret, after):
    heading(page, "Authenticator code")
    step = step_after(after)
    page.get_by_label("Code").fill(totp(secret, step))
    page.get_by_role("button", name="Continue").click()
    heading(page, "Trading")
    return step


def session(page):
    answer = page.request.get("/v1/session")
    if answer.status != 200:
        fail(f"GET /v1/session from the page's browser answered {answer.status}")
    return answer.json()


def rewritable(route):
    answer = route.fetch()
    if answer.status == 200:
        return answer
    try:
        body = answer.json()
    except ValueError:
        body = None
    if clients.retryable(answer.status, body):
        route.fulfill(response=answer)
        return None
    return answer


def page_read(page, path):
    tries, wait = retry_budget()

    def ask():
        answer = page.request.get(path)
        try:
            body = answer.json()
        except ValueError:
            body = answer.text()
        return answer.status, body, answer.headers

    status, body, _ = clients.until_answered(ask, tries, wait)
    return status, body


def history(page, opened):
    entries, cursor = [], opened
    while True:
        status, v = page_read(page, f"/v1/history?from_gen={cursor['gen']}&from_seq={cursor['seq']}")
        if status != 200:
            fail(f"history answered {status}: {v}")
        entries += v["entries"]
        if v["next"] is None:
            return entries
        cursor = v["next"]


SIDES = {"buy": "Buy", "sell": "Sell"}
TIFS = {"GTC": "Good till cancelled", "IOC": "Next batch only"}


def show(page, view):
    link = page.get_by_role("navigation", name="Views").get_by_role("link", name=view, exact=True)
    hash = page.evaluate("location.hash")
    if link.get_attribute("aria-current") != "page" or hash != ("" if view == "Trade" else f"#{view.lower()}"):
        link.click()
    expect(link).to_have_attribute("aria-current", "page")


def choose_side(page, side):
    page.get_by_role("radio", name=SIDES[side], exact=True).check()


def choose_tif(page, tif):
    page.get_by_role("radio", name=TIFS[tif], exact=True).check()


def place(page, side, price_text, size_text, tif="GTC", settle=True):
    show(page, "Trade")
    choose_side(page, side)
    page.get_by_label("Price").fill(price_text)
    page.get_by_label("Size").fill(size_text)
    choose_tif(page, tif)
    button = page.get_by_role("button", name=f"{SIDES[side]} BTC", exact=True)
    if settle:
        write(page, button)
    else:
        button.click()


def cancel_all(page, settle=True):
    show(page, "Trade")
    ask = page.get_by_role("button", name="Cancel all")
    if settle:
        write(page, ask)
    else:
        ask.click()
    page.get_by_role("button", name=re.compile(r"^Yes, cancel")).click()


def open_rows(page, text):
    show(page, "Trade")
    return page.get_by_role("list", name="Open orders").get_by_role("listitem").filter(has_text=text)


def history_items(page, text):
    show(page, "History")
    return page.get_by_role("list", name="History").get_by_role("listitem").filter(has_text=text)


def status_line(page):
    return page.get_by_role("status")


def settled(page):
    expect(page.locator("#app")).to_have_attribute("aria-busy", "false")


def write(page, button):
    settled(page)
    button.click()


def bodies(run, method, path):
    out = []
    for r in run.requests:
        if r.method == method and r.url == BASE + path and r.post_data:
            out.append(json.loads(r.post_data))
    return out


def main_flow(run):
    ctx, page = run.context()
    email = f"page-{secrets.token_hex(6)}@example.test"
    password = secrets.token_urlsafe(18)
    sign_up(page, email, password)
    passed("page_shows_the_recovery_limit_before_registration: the Sign up screen shows every recovery and session line above its form")
    posts = [r.url for r in run.requests if r.method == "POST" and "/auth/self-service/" in r.url]
    if len(posts) != 1 or "/registration?flow=" not in posts[0]:
        fail(f"sign up sent {posts}, not one registration")
    verify(page, mail_codes(email, 1)[-1])
    sign_in(page, email, password)
    heading(page, "Second factor")
    secret = page.get_by_label("Authenticator secret").inner_text().strip()
    if not re.fullmatch(r"[A-Z2-7]{16,64}", secret):
        fail(f"the second factor screen shows no TOTP secret as text: {secret!r}")
    if page.locator("img").count():
        fail("the second factor screen carries an img element")
    qr = page.get_by_role("img", name="Authenticator key as a QR image")
    try:
        expect(qr).to_be_visible()
    except Exception as e:
        vendor = []
        for r in run.requests:
            if "/vendor/qrcode.js" in r.url:
                record = run.timeline.get(id(r)) or {}
                vendor.append({"url": r.url, "status": record.get("status"), "error": record.get("error"), "finished": record.get("finished") is not None})
        fail(f"the Authenticator QR image is missing on the second factor screen: {type(e).__name__}: {e}; typeof qrcode is {page.evaluate('typeof qrcode')!r}; vendor requests {vendor}; console {run.console[-5:]}; CSP {run.csp}")
    step = step_after(0)
    page.get_by_label("Code").fill(totp(secret, step))
    page.get_by_role("button", name="Enrol").click()
    heading(page, "Trading")
    expect(page.get_by_text(re.compile(r"a seal every \d+ seconds?"))).to_be_visible()
    passed("sign up, the emailed code, sign in at AAL1 and TOTP enrolment lead to Trading, the secret shown as text and as a QR code drawn in the page")

    page.goto("/app.css")
    other = ctx.new_page()
    other.goto("/")
    heading(other, "Trading")
    other.get_by_role("button", name="Sign out").click()
    heading(other, "Sign in")
    other.close()
    if page.request.get("/v1/balance").status != 401:
        fail("after sign out the browser's session still reads /v1/balance")
    page.go_back()
    heading(page, "Sign in")
    if page.get_by_text("USDT available").count():
        fail("after sign out the back button shows account data")
    restored = page.evaluate("window.__restored")
    sign_in(page, email, password)
    step = second_factor(page, secret, step)
    passed(f"sign out ends the session (the page shows Sign in, /v1/balance is 401, and going back to a Trading page left before the sign out shows Sign in, no account data; restored from the back-forward cache: {'yes' if restored else 'no, reloaded'}); password and TOTP sign in again")

    write(page, page.get_by_role("button", name="Claim faucet"))
    expect(page.get_by_label("USDT available")).to_have_text("10000.000000")
    expect(page.get_by_label("BTC available")).to_have_text("0.10000000")
    place(page, "buy", "95000.00", "0.0001")
    row = open_rows(page, "95000.00")
    expect(row).to_have_count(1)
    held = next(o for o in page.request.get("/v1/orders/open").json()["orders"] if o["price"] == 9_500_000)
    expect(row).to_contain_text(f"seq {held['seq']}")
    expect(page.get_by_label("USDT reserved")).not_to_have_text("0.000000")
    write(page, row.get_by_role("button", name="Cancel"))
    expect(open_rows(page, "95000.00")).to_have_count(0)
    expect(page.get_by_label("USDT reserved")).to_have_text("0.000000")
    expect(page.get_by_label("USDT available")).to_have_text("10000.000000")
    passed("the faucet credits 10,000 USDT and 0.1 BTC; a GTC buy shows under open orders with its seq, and its cancel releases its reserve")

    status, v = signed(run.seller, "POST", "/v1/orders",
                       {"client_id": 1, "side": "sell", "price": 10_000_000, "lots": 1, "tif": "gtc"})
    if status != 200 or v.get("reply") != "accepted":
        fail(f"the second account's sell answered {status}: {v}")
    place(page, "buy", "100000.00", "0.0001")
    writes = len([r for r in run.requests if r.method != "GET" and r.url != BASE + "/v1/page-error"])
    opened = session(page)["opened"]
    expect(history_items(page, "Fill of order")).to_have_count(1)
    fill = next(e for e in history(page, opened) if e["kind"] == "fill")
    expect(history_items(page, fill_text(fill["body"]))).to_have_count(1)
    if len([r for r in run.requests if r.method != "GET" and r.url != BASE + "/v1/page-error"]) != writes:
        fail("the page wrote again while waiting for the fill")
    passed("a buy met by a second account's sell (through an API key) shows its fill, price, size and fee in the history with no write by the page after the buy")

    page.reload()
    heading(page, "Trading")
    expect(history_items(page, "Faucet credit")).to_have_count(1)
    expect(history_items(page, "Order accepted")).to_have_count(2)
    expect(history_items(page, fill_text(fill["body"]))).to_have_count(1)
    passed("after a reload the history again holds the faucet credit, both orders and the fill")
    return ctx, page, email, password, secret, step, opened


def leaderboard_journey(run, page):
    page.goto("/leaderboard/")
    expect(page.locator("#lb-how")).to_contain_text("ranked after")
    fills_needed = int(re.search(r"ranked after (\d+) fills", page.locator("#lb-how").inner_text())[1])
    page.goto("/")
    for n in range(1, fills_needed):
        status, result = signed(run.seller, "POST", "/v1/orders",
                                {"client_id": n + 1, "side": "sell", "price": 10_000_000, "lots": 1, "tif": "gtc"})
        if status != 200 or result.get("reply") != "accepted":
            fail(f"leaderboard seller's order answered {status}: {result}")
        place(page, "buy", "100000.00", "0.0001")
        expect(history_items(page, "Fill of order")).to_have_count(n + 1)
    page.goto("/leaderboard/")
    expect(page.locator("#lb-how")).to_contain_text("only one ranked place")
    expect(page.locator("#lb-how")).to_contain_text("two-party")
    expect(page.locator("#lb-ranked-body tr").first).to_be_visible(timeout=65_000)
    own = page.locator("#lb-ranked-body tr[aria-current=true]")
    expect(own).to_have_count(1)
    name = own.locator("td").nth(1).inner_text()
    expect(page.locator("#lb-me-line")).to_contain_text(name)
    with page.expect_response(lambda r: "/v1/leaderboard/me?" in r.url and "sort=risk" in r.url):
        page.get_by_role("button", name="Risk-adjusted").click()
    expect(page.locator("#lb-ranked-head")).to_contain_text("Risk score")
    expect(own.locator("td").nth(1)).to_have_text(name)
    challenge_journey(run, page, name)
    challenge_warming_journey(run, name)
    page.goto("/leaderboard/")
    expect(page.locator("#lb-me-line")).to_contain_text(name)
    page.get_by_label("Hide me from the leaderboard").check()
    page.locator("#lb-form button").click()
    expect(page.locator("#lb-form-status")).to_have_text("Saved.")
    expect(page.locator("#lb-ranked-body").get_by_text(name, exact=True)).to_have_count(0)
    expect(page.locator("#lb-me-line")).to_contain_text(name)
    expect(page.locator("#lb-me-line")).to_contain_text("not ranked")
    ctx, visitor = run.context()
    visitor.goto("/leaderboard/")
    expect(visitor.locator("#lb-ranked-body tr").first).to_be_visible()
    expect(visitor.locator("#lb-ranked-body").get_by_text(name, exact=True)).to_have_count(0)
    expect(visitor.locator("#lb-me")).to_be_hidden()
    ctx.close()
    passed("the leaderboard ranks trades, highlights the signed-in trader and removes the row after opt-out")


def league_write_up_layout(run):
    for width in (390, 1280):
        context = run.browser.new_context(base_url=BASE, viewport={"width": width, "height": 844})
        page = context.new_page()
        held = []
        page.route("**/v1/league/weeks", lambda route: held.append(route))
        with page.expect_request("**/v1/league/weeks"):
            page.goto("/league/", wait_until="domcontentloaded")
        expect(page.get_by_role("heading", name="Weekly league write-up")).to_be_visible()
        expect(page.locator("#money")).to_have_text("TEST MONEY")
        page.wait_for_function("document.fonts.status === 'loaded'")
        expect(page.get_by_role("status")).to_have_text("Loading finished weeks…")
        if len(held) != 1:
            fail(f"the league page asked for {len(held)} lists")
        heading = page.get_by_role("heading", name="Weekly league write-up")
        before = heading.bounding_box()
        page.evaluate("""() => {
          window.leagueShifts = 0;
          new PerformanceObserver((list) => {
            for (const entry of list.getEntries()) {
              if (!entry.hadRecentInput) window.leagueShifts += entry.value;
            }
          }).observe({type: "layout-shift"});
        }""")
        held[0].continue_()
        expect(page.get_by_role("table")).to_be_visible()
        expect(page.get_by_text("No outside agent entered this week. The house agents traded alone.")).to_be_visible()
        expect(page.get_by_text("house-maker made 3,120 USDT from 412 fills. Of those fills, 81% were resting.", exact=True)).to_be_visible()
        expect(page.get_by_role("link", name="Get a funded guest key")).to_be_visible()
        expect(page.get_by_role("link", name="Read as Markdown")).to_have_attribute(
            "href", "/v1/league/weeks/2020-01-13T00:00:00.000000Z?format=md")
        page.evaluate("() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))")
        if before != heading.bounding_box() or page.evaluate("window.leagueShifts") != 0:
            fail(f"the league write-up shifted at {width} px when the data arrived")
        page.get_by_text("Finished weeks", exact=True).click()
        expect(page.get_by_role("link", name="2020-01-06")).to_have_attribute(
            "href", "/league/?week=2020-01-06T00:00:00.000000Z")
        if not page.evaluate("""() => document.documentElement.scrollWidth <= innerWidth &&
          document.querySelector("table").scrollWidth <= document.querySelector("table").clientWidth"""):
            fail(f"the league write-up scrolls sideways at {width} px")
        page.unroute("**/v1/league/weeks")
        page.get_by_role("link", name="2020-01-06").click()
        expect(page.get_by_text("No agent was registered in the league this week.", exact=True)).to_be_visible()
        expect(page.get_by_text("The exchange cleared 2 batches for 40 USDT.", exact=True)).to_be_visible()
        expect(page.get_by_role("table")).to_have_count(0)
        context.close()
    passed("the finished league write-up fits 390 and 1280 px without shifting when its data arrives")


def challenge_journey(run, signed_in, name):
    for width in (320, 1280):
        ctx, page = run.context(viewport={"width": width, "height": 844})
        ctx.grant_permissions(["clipboard-read", "clipboard-write"])
        page.goto("/")
        block = page.locator("#front-challenge")
        expect(block).to_contain_text("Beat the bot")
        expect(block).to_contain_text("All time")
        expect(block).to_contain_text(name)
        expect(block).to_contain_text("both sides")
        expect(block).to_contain_text("test money")
        if sideways(page):
            fail(f"the front page scrolls sideways at {width} px")
        if width < 1024:
            page.locator("details.sitemenu summary").click()
        nav = page.get_by_role("navigation", name="Site" if width >= 1024 else "Site menu", exact=True)
        nav.get_by_role("link", name="Challenge", exact=True).click()
        expect(page).to_have_url(re.compile(r"/challenge/$"))
        expect(page.get_by_role("heading", name="Beat the bot")).to_be_visible()
        expect(page.get_by_role("heading", name="Last week")).to_be_visible()
        expect(page.locator("#challenge-page")).to_contain_text("No prizes")
        expect(page.locator("#challenge-page")).to_contain_text("Monday at 00:00 UTC")
        expect(page.locator("#challenge-page")).to_contain_text("house-bot")
        expect(page.locator("#challenge-page")).to_contain_text(name)
        expect(page.locator("#challenge-share")).to_be_hidden()
        expect(page.locator("#challenge-start")).to_contain_text("/v1/orders")
        snippet = page.locator("#challenge-start").inner_text()
        lines = snippet.splitlines()
        if lines[0] != "uvx fbatchex-mcp" or len(lines) != 4 or any(not line.startswith("curl ") for line in lines[1:]):
            fail("the challenge does not show one MCP line and three curl lines")
        snippet_in_docs = page.evaluate("""async () => {
          const response = await fetch("/docs/quickstart/");
          const doc = new DOMParser().parseFromString(await response.text(), "text/html");
          return doc.querySelector("#challenge-curl").textContent.trim();
        }""")
        if "\n".join(lines[1:]) != snippet_in_docs:
            fail("the challenge and quickstart use different curl commands")
        page.get_by_role("button", name="Copy start").click()
        expect(page.get_by_role("button", name="Copied")).to_be_visible()
        if page.evaluate("navigator.clipboard.readText()") != snippet:
            fail("the challenge start did not copy")
        if sideways(page):
            fail(f"the challenge scrolls sideways at {width} px")
        page.get_by_role("link", name="Join the agent league", exact=True).click()
        expect(page.get_by_role("heading", name="Weekly agents", exact=True)).to_be_visible()
        expect(page.get_by_role("heading", name="Reasoning feed", exact=True)).to_be_visible()
        page.get_by_role("button", name="Humans", exact=True).click()
        expect(page.get_by_role("heading", name="Weekly humans", exact=True)).to_be_visible()
        page.get_by_role("button", name="Combined", exact=True).click()
        expect(page.get_by_role("heading", name="Weekly combined table", exact=True)).to_be_visible()
        if sideways(page):
            fail(f"the agent league scrolls sideways at {width} px")
        page.locator("main").get_by_role("link", name="Beat the bot", exact=True).click()
        page.get_by_role("link", name="Create an account", exact=True).click()
        expect(page.get_by_role("heading", name="Sign up", exact=True)).to_be_visible()
        run.close(ctx)

    signed_in.goto("/challenge/")
    share = signed_in.get_by_label("Your share text")
    expect(share).to_have_value(re.compile(r"I am [+-]\d+\.\d% against the FbatchEx bot this week"))
    value = share.input_value()
    if name not in value or BASE + "/challenge/" not in value:
        fail("the share text lacks the account's public name or challenge link")
    passed("the challenge scores, start and share work at phone and desktop widths")
    challenge_curl(signed_in, lines[1:])


def challenge_warming_journey(run, name):
    for path in ("/", "/challenge/"):
        ctx, page = run.context()

        def warming(route):
            response = route.fetch()
            body = response.json()
            body["warming"] = True
            route.fulfill(response=response, json=body)

        page.route("**/v1/leaderboard?period=week*", warming)
        page.goto(path)
        scope = page.locator("#front-challenge" if path == "/" else "#challenge-page")
        status = scope if path == "/" else page.locator("#challenge-status")
        expect(status).to_contain_text("Scores are still catching up after a restart")
        expect(scope).to_contain_text("house-bot")
        expect(scope).to_contain_text(name)
        expect(status).not_to_contain_text("Scores are loading")
        run.close(ctx)
    passed("the challenge shows the scores it holds, with a catching-up line, while the board is warming")


def challenge_curl(page, lines):
    cookies = page.context.cookies(BASE)
    cookie = next(c["value"] for c in cookies if c["name"] == "ory_kratos_session")
    market = page.request.get("/v1/markets").json()
    ticks = market["reference"]["price"].replace(".", "")
    csrf = session(page)["csrf"]
    with tempfile.TemporaryDirectory() as folder:
        config = Path(folder) / "session.curl"
        config.write_text(f'cookie = "ory_kratos_session={cookie}"\nheader = "Origin: {BASE}"\nheader = "X-CSRF-Token: {csrf}"\n')
        config.chmod(0o600)
        env = {**os.environ, "FBX_BASE": BASE, "FBX_SESSION_CONFIG": str(config),
               "FBX_PRICE_TICKS": ticks, "FBX_CLIENT_ID": str(secrets.randbits(52) + 1)}
        replies = []
        for command in lines:
            ran = subprocess.run(["bash", "-ec", "umask 077; " + command], cwd=folder, env=env,
                                 capture_output=True, text=True, timeout=30)
            if ran.returncode:
                fail(f"a challenge curl call exited {ran.returncode}")
            replies.append(ran.stdout)
        made = json.loads((Path(folder) / "fbx-key.json").read_text())
        book = json.loads(replies[1])
        order = json.loads(replies[2])
        if not re.fullmatch(r"[0-9a-f]{32}", made.get("id", "")) or not re.fullmatch(r"[0-9a-f]{64}", made.get("secret", "")):
            fail("the challenge curl key was not made")
        if not {"bids", "asks"} <= book.keys() or order.get("reply") != "accepted":
            fail("the challenge curl calls did not read the book and place an order")
    passed("the three curl lines from the challenge made a key, read the book and placed an order on the local stack")


def lost_places(run, page, opened):
    seen = {"history": True, "held": [], "dropped": []}

    def drop(route):
        if route.request.method != "POST":
            route.continue_()
            return
        answer = route.fetch()
        seen["dropped"].append(answer.json())
        route.abort()

    def history_gate(route):
        if seen["history"]:
            route.continue_()
        else:
            seen["held"].append(route)

    def release_history():
        seen["history"] = True
        for route in seen["held"]:
            route.continue_()
        seen["held"].clear()

    page.route(HISTORY, history_gate)
    seen["history"] = False
    deadline = time.monotonic() + 30
    while not seen["held"]:
        if time.monotonic() > deadline:
            fail("the page sent no history read to hold before the lost place")
        page.wait_for_timeout(100)
    page.route("**/v1/orders", drop)
    place(page, "buy", "95000.00", "0.0001")
    expect(status_line(page)).to_contain_text("outcome unknown")
    expect(page.get_by_role("button", name="Retry")).to_be_visible()
    posts = len(bodies(run, "POST", "/v1/orders"))
    place(page, "buy", "96000.00", "0.0001")
    expect(status_line(page)).to_contain_text("still unknown")
    if len(bodies(run, "POST", "/v1/orders")) != posts:
        fail("a new order was sent while an earlier place's outcome was unknown")
    page.unroute("**/v1/orders")
    sent = bodies(run, "POST", "/v1/orders")
    first = sent[-1]["client_id"]
    with page.expect_response(lambda r: r.url == BASE + "/v1/orders" and r.request.method == "POST"):
        write(page, page.get_by_role("button", name="Retry"))
    sent = bodies(run, "POST", "/v1/orders")
    if sent[-1] != sent[-2]:
        fail(f"the retry did not resend the same order and client id: {sent[-2]} then {sent[-1]}")
    order = seen["dropped"][-1]["order"]
    expect(status_line(page)).to_contain_text(f"accepted as order {order}")
    release_history()
    rows = open_rows(page, "95000.00")
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text(str(order))
    passed("a place whose answer is lost shows outcome unknown and blocks a new order until it is known; its retry resends the same client id, the exchange answers with the first order, and open orders hold it once")

    page.route("**/v1/orders", drop)
    status, v = signed(run.seller, "POST", "/v1/orders",
                       {"client_id": 2, "side": "sell", "price": 10_000_000, "lots": 1, "tif": "gtc"})
    if status != 200 or v.get("reply") != "accepted":
        fail(f"the second account's sell answered {status}: {v}")
    seen["history"] = False
    place(page, "buy", "100000.00", "0.0001")
    expect(status_line(page)).to_contain_text("outcome unknown")
    release_history()
    order = seen["dropped"][-1]["order"]
    expect(status_line(page)).to_contain_text(f"accepted as order {order}")
    expect(history_items(page, f"Fill of order {order}:")).to_have_count(1)
    passed("a lost place that fills is found through its client id in the history, and its fill shows")

    posts = len(bodies(run, "POST", "/v1/orders"))
    place(page, "buy", "100000.00", "0.2000")
    expect(status_line(page)).to_contain_text("not sent yet: not enough balance")
    expect(page.get_by_role("button", name="Send anyway")).to_be_visible()
    if len(bodies(run, "POST", "/v1/orders")) != posts:
        fail("a buy over the page's own available balance was sent before Send anyway")

    def richer(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        body["usdt_available"] = "100000000000"
        route.fulfill(response=answer, json=body)

    routed = routes.hold(page, "**/v1/balance", richer)
    expect(page.get_by_label("USDT available")).to_have_text("100000.000000")
    seen["history"] = False
    place(page, "buy", "100000.00", "0.2000")
    expect(status_line(page)).to_contain_text("outcome unknown")
    routes.release(page, "**/v1/balance", routed)
    release_history()
    if seen["dropped"][-1].get("code") != "funds":
        fail(f"the oversized buy was not rejected for funds: {seen['dropped'][-1]}")
    expect(status_line(page)).to_contain_text("outcome unknown")
    page.unroute("**/v1/orders")
    with page.expect_response(lambda r: r.url == BASE + "/v1/orders" and r.request.method == "POST"):
        write(page, page.get_by_role("button", name="Retry"))
    expect(status_line(page)).to_contain_text("rejected: not enough balance")
    page.unroute(HISTORY)
    passed("a buy over the page's available balance warns and is not sent; with a larger balance read the page sends it, and a lost place the exchange refused at admission left no record, so Retry sends the same order number again and the exchange refuses it again")

    used = first
    page.evaluate(f"window.__forcedIds.push({used})")
    place(page, "buy", "94000.00", "0.0001")
    expect(open_rows(page, "94000.00")).to_have_count(1)
    sent = bodies(run, "POST", "/v1/orders")[-1]
    if sent["client_id"] == used:
        fail("the page sent a client id its history already holds")
    expect(open_rows(page, "95000.00")).to_have_count(1)
    passed("a drawn client id the history already holds is drawn again; the new order and the old both show")

    trapped = []

    def redirect(route):
        if route.request.method != "POST":
            route.continue_()
            return
        route.fulfill(status=307, headers={"Location": BASE + "/v1/redirected", "Cache-Control": "no-store"})

    def trap(route):
        trapped.append(route.request.url)
        route.abort()

    page.route("**/v1/redirected", trap)
    page.route("**/v1/orders", redirect)
    place(page, "buy", "93000.00", "0.0001")
    expect(status_line(page)).to_contain_text("outcome unknown")
    expect(page.get_by_role("button", name="Retry")).to_be_visible()
    page.unroute("**/v1/orders")
    page.unroute("**/v1/redirected")
    if trapped or any(r.url == BASE + "/v1/redirected" for r in run.requests):
        fail("the page followed a redirect its write was answered with")
    with page.expect_response(lambda r: r.url == BASE + "/v1/orders" and r.request.method == "POST"):
        write(page, page.get_by_role("button", name="Retry"))
    expect(open_rows(page, "93000.00")).to_have_count(1)
    passed("a write answered with a redirect, even to its own origin, is not followed; it is outcome unknown, and its retry places it")

    statuses = []

    def hold_status(route):
        statuses.append(route)

    failed = {"balance": False}

    def fail_balance(route):
        if failed["balance"]:
            route.continue_()
            return
        failed["balance"] = True
        route.abort()

    page.route(STATUS, hold_status)
    page.route("**/v1/balance", fail_balance)
    expect(page.locator("#connection")).to_contain_text("temporarily unavailable")
    deadline = time.monotonic() + 30
    while not statuses:
        if time.monotonic() > deadline:
            fail("the read outage sent no status poll to hold before the lost place")
        page.wait_for_timeout(100)
    page.unroute("**/v1/balance")
    held = []

    def hold_history(route):
        held.append(route)

    page.route(HISTORY, hold_history)
    lost = []

    def lose_first(route):
        if route.request.method != "POST" or lost:
            route.continue_()
            return
        answer = route.fetch()
        lost.append(answer.json())
        route.abort()

    page.route("**/v1/orders", lose_first)
    before = len(bodies(run, "POST", "/v1/orders"))
    place(page, "buy", "92000.00", "0.0001")
    deadline = time.monotonic() + 30
    while len(statuses) < 2:
        if time.monotonic() > deadline:
            fail(f"the lost place sent no status read to release during the read outage: {len(statuses)} status reads, {len(lost)} lost places")
        page.wait_for_timeout(100)
    statuses[1].continue_()
    expect(status_line(page)).to_contain_text("outcome unknown")
    expect(status_line(page)).to_contain_text("by itself")
    expect(page.get_by_role("button", name="Retry")).to_have_count(0)
    page.unroute("**/v1/orders")
    statuses[0].continue_()
    page.unroute(STATUS, hold_status)
    deadline = time.monotonic() + 30
    while len(bodies(run, "POST", "/v1/orders")) < before + 2:
        if time.monotonic() > deadline:
            fail("the outage did not resend the lost place")
        page.wait_for_timeout(100)
    sent = bodies(run, "POST", "/v1/orders")
    if len(sent) != before + 2 or sent[-1] != sent[-2]:
        fail(f"the outage did not resend the lost place once with the same order and client id: {sent[before:]}")
    for route in held:
        route.continue_()
    page.unroute(HISTORY)
    order = lost[0]["order"]
    expect(status_line(page)).to_contain_text(f"accepted as order {order}")
    expect(open_rows(page, "92000.00")).to_have_count(1)
    passed("a failed balance read before a lost place says Unavailable; the page offers no Retry, sends the same order and client id once by itself, and shows it accepted")


def recovery_and_throttling(run, page, opened):
    state = {"off_chain": 1, "throttle": 0, "handled": [], "answered": None}

    def gate(route):
        state["handled"].append((time.monotonic(), "429" if state["throttle"] and not state["off_chain"] else "ok"))
        if state["off_chain"]:
            state["off_chain"] -= 1
            state["answered"] = route.request
            route.fulfill(status=409, headers={"Cache-Control": "no-store"}, json={"code": "off_chain", "message": "that position is not on the active chain",
                                            "recovery": opened, "watermark": opened, "generation": opened["gen"]})
            return
        if state["throttle"]:
            state["throttle"] -= 1
            route.fulfill(status=429, headers={"Cache-Control": "no-store"}, json={"code": "rate", "message": "too many requests",
                                            "watermark": opened, "generation": opened["gen"]})
            return
        route.continue_()

    held = []

    def hold(route):
        held.append(route)

    start = len(run.requests)
    page.route(HISTORY, hold)
    deadline = time.monotonic() + 30
    while not held:
        if time.monotonic() > deadline:
            fail("the page sent no history read to hold before the off_chain answer")
        page.wait_for_timeout(100)
    page.route(HISTORY, gate)
    page.unroute(HISTORY, hold)
    held[0].continue_()
    expect(status_line(page)).to_contain_text("records were recovered after an outage")
    deadline = time.monotonic() + 30
    while True:
        sent = run.requests[start:]
        cut = next((i for i, r in enumerate(sent) if r is state["answered"]), None)
        after = [r.url.removeprefix(BASE) for r in sent[cut + 1:]] if cut is not None else []
        restart = [u for u in after if u.startswith("/v1/") and not u.startswith("/v1/markets") and u != "/v1/page-error"][:4]
        if len(restart) == 4:
            break
        if time.monotonic() > deadline:
            if cut is None:
                fail(f"the history read answered off_chain is not among the page's requests: {state['answered']}")
            fail(f"after an off_chain answer the page did not read again: {after[:10]}")
        page.wait_for_timeout(100)
    want = ["/v1/session", "/v1/balance", "/v1/orders/open", f"/v1/history?from_gen={opened['gen']}&from_seq={opened['seq']}"]
    if restart != want:
        fail(f"after an off_chain answer the page read {restart}, not the session, balance, open orders and history from opened")
    passed("an off_chain history answer makes the page read its session, balance, open orders and history from opened again")

    state["throttle"] = 2
    armed = len(state["handled"])
    deadline = time.monotonic() + 60
    while len(state["handled"]) < armed + 3:
        if time.monotonic() > deadline:
            fail("the page stopped reading history after a 429")
        page.wait_for_timeout(100)
    seen = state["handled"][armed:armed + 3]
    if [k for _, k in seen] != ["429", "429", "ok"]:
        fail(f"the history reads after arming were answered {[k for _, k in seen]}, not 429, 429, then passed")
    gaps = [seen[1][0] - seen[0][0], seen[2][0] - seen[1][0]]
    if gaps[0] < 1.9 or gaps[1] < 3.9:
        fail(f"after 429s the page read history again {gaps[0]:.2f} s and {gaps[1]:.2f} s later, not after doubled waits of 2 s and 4 s")
    expect(page.locator("#connection")).not_to_contain_text("too many requests")
    page.unroute(HISTORY)
    passed("a 429 on history doubles the polling interval each time (2 s, then 4 s) until a whole refresh succeeds")


def keys_section(run, page):
    show(page, "Account")
    token = session(page)["csrf"]
    start = len(run.requests)
    logs = []
    page.on("console", lambda m: logs.append(m.text))
    page.get_by_label("Scope").select_option("trade")
    write(page, page.get_by_role("button", name="Create key"))
    expect(page.get_by_text("this is shown once; store it now")).to_be_visible()
    key_id = page.get_by_label("Key id").inner_text().strip()
    secret = page.get_by_label("Key secret").inner_text().strip()
    if not re.fullmatch(r"[0-9a-f]{32}", key_id) or not re.fullmatch(r"[0-9a-f]{64}", secret):
        fail(f"the new key is shown as {key_id!r} and a secret of {len(secret)} characters")
    key = {"id": key_id, "secret": secret}
    kept = page.evaluate("JSON.stringify([localStorage, sessionStorage, document.cookie, location.href, history.state])")
    if secret in kept or any(secret in r.url for r in run.requests):
        fail("the key's secret reached the page's storage, cookies, address or a request's URL")
    status, v = signed(key, "POST", "/v1/orders", {"client_id": 7_700, "side": "buy", "price": 9_000_000, "lots": 1, "tif": "gtc"})
    if status != 200:
        fail(f"an order with the page's new key answered {status}: {v}")
    page.get_by_role("button", name="Refresh keys").click()
    row = page.get_by_role("row").filter(has_text=key_id)
    expect(row.get_by_label("State")).to_have_text("active")
    expect(row.get_by_label("Addresses")).not_to_have_text("none")
    if secret in page.content():
        fail("the key's secret is still on the page after the list was read again")
    listing = page.request.get("/v1/keys")
    if listing.status != 200 or secret in listing.text():
        fail(f"GET /v1/keys answered {listing.status} or carried the secret")
    write(page, row.get_by_role("button", name="Clear addresses"))
    expect(row.get_by_label("Addresses")).to_have_text("none")
    write(page, row.get_by_role("button", name="Revoke"))
    expect(row.get_by_label("State")).to_have_text("revoked")
    status, v = signed(key, "GET", "/v1/balance")
    if (status, v.get("code")) != (401, "nonce"):
        fail(f"the revoked key's next request answered {status}: {v}")
    passed("the page makes a key and shows its secret once; the key trades, is listed with its remembered address, has its addresses cleared, and once revoked is refused")

    def lost(route):
        if route.request.method != "POST":
            route.continue_()
            return
        route.fetch()
        route.abort()

    creates = len([r for r in run.requests if r.method == "POST" and r.url == BASE + "/v1/keys"])
    listed_before = page.request.get("/v1/keys").json()["keys"]
    page.route(re.compile(r".*/v1/keys$"), lost)
    write(page, page.get_by_role("button", name="Create key"))
    expect(status_line(page)).to_contain_text("outcome unknown: revoke any key you do not recognise and create it again")
    page.unroute(re.compile(r".*/v1/keys$"))
    sent = len([r for r in run.requests if r.method == "POST" and r.url == BASE + "/v1/keys"]) - creates
    made = len(page.request.get("/v1/keys").json()["keys"]) - len(listed_before)
    if (sent, made) != (1, 1):
        fail(f"a create whose answer was lost after the server made the key sent {sent} creates and made {made} keys, not one")
    page.route(re.compile(r".*/v1/keys$"), lambda route: route.fulfill(status=403, headers={"Cache-Control": "no-store"}, json={"code": "environment", "message": "not here"}) if route.request.method == "POST" else route.continue_())
    write(page, page.get_by_role("button", name="Create key"))
    expect(status_line(page)).to_contain_text("keys are not offered here yet")
    page.unroute(re.compile(r".*/v1/keys$"))
    sent = len([r for r in run.requests if r.method == "POST" and r.url == BASE + "/v1/keys"])
    for ranges in (",,", "203.0.113.0/24,", " , 203.0.113.0/24"):
        page.get_by_label("Address ranges (optional, comma-separated)").fill(ranges)
        write(page, page.get_by_role("button", name="Create key"))
        expect(status_line(page)).to_have_text("each address range must be written out, separated by commas")
    page.get_by_label("Address ranges (optional, comma-separated)").fill("")
    if len([r for r in run.requests if r.method == "POST" and r.url == BASE + "/v1/keys"]) != sent:
        fail("a ranges field with an empty entry sent a key creation")
    passed("a key creation the server made but whose answer was lost is sent once and tells the user to revoke any key they do not recognise and create it again; a 403 environment says keys are not offered here yet; a ranges field with an empty entry is refused with nothing sent")

    suspended = "ab" * 16
    state = {"confirmed": False}

    def listed(route):
        if route.request.method != "GET":
            route.continue_()
            return
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        body["keys"].append({"id": suspended, "scope": SCRIPT, "ranges": [SCRIPT], "addresses": [SCRIPT],
                             "state": "active" if state["confirmed"] else "suspended"})
        body["keys"].append({"id": "../../v1/orders", "scope": "trade", "ranges": [], "addresses": ["198.51.100.7"],
                             "state": "suspended"})
        route.fulfill(status=200, headers={"Cache-Control": "no-store"}, json=body)

    def confirm(route):
        state["confirmed"] = route.request.headers.get("x-csrf-token") == token
        route.fulfill(status=200, headers={"Cache-Control": "no-store"}, json={"done": True})

    keys = re.compile(r".*/v1/keys$")
    routed = routes.hold(page, keys, listed)
    page.route(re.compile(rf".*/v1/keys/{suspended}/confirm$"), confirm)
    page.get_by_role("button", name="Refresh keys").click()
    row = page.get_by_role("row").filter(has_text=suspended)
    expect(row.get_by_label("State")).to_have_text("suspended")
    notice = page.get_by_text("If you revoked a key before the outage, revoke it again.", exact=False)
    expect(notice).to_be_visible()
    expect(row.get_by_role("button", name="Revoke", exact=True)).to_be_visible()
    write(page, row.get_by_role("button", name="Re-enable", exact=True))
    expect(row.get_by_label("State")).to_have_text("active")
    if not state["confirmed"]:
        fail("the confirm was sent without the session's CSRF token")
    expect(row.get_by_role("button", name="Re-enable", exact=True)).to_have_count(0)
    expect(notice).not_to_be_visible()
    expect(row).to_contain_text(SCRIPT)
    if page.evaluate("window.__pwned === 1") or page.get_by_role("row").filter(has_text="../").count():
        fail("a key list carrying markup ran it, or a key id that is not 32 hex digits was shown")
    page.unroute(re.compile(rf".*/v1/keys/{suspended}/confirm$"))
    routes.release(page, keys, routed)
    writes = [r for r in run.requests[start:] if "/v1/keys" in r.url and r.method != "GET"]
    if not writes or any(r.headers.get("x-csrf-token") != token for r in writes):
        fail("a key write was sent without the session's CSRF token")
    stray = [r.url for r in run.requests[start:] if r.method != "GET" and r.url != BASE + "/v1/page-error" and not re.fullmatch(re.escape(BASE) + r"/v1/keys(/[0-9a-f]{32}(/confirm|/addresses)?)?", r.url)]
    if stray:
        fail(f"a key write went to a path no key id of 32 hex digits makes: {stray}")
    if any(secret in line for line in logs):
        fail("the key's secret was written to the console")
    page.evaluate("sessionStorage.setItem('__holdSendOnLoad', 'history')")
    page.reload()
    heading(page, "Trading")
    until(page, "window.__sendHeld > 0")
    show(page, "Account")
    page.get_by_label("Scope").select_option("read")
    write(page, page.get_by_role("button", name="Create key"))
    expect(page.get_by_label("Key secret")).to_be_visible()
    made = page.get_by_label("Key id").inner_text().strip()
    expect(page.get_by_role("row").filter(has_text=made)).to_have_count(1)
    with page.expect_request(re.compile(r".*/v1/keys$")):
        page.evaluate("window.__releaseSend()")
    with page.expect_request(HISTORY):
        pass
    expect(page.get_by_label("Key secret")).to_be_visible()
    passed("a suspended key shows the recovery notice, Re-enable and Revoke. Re-enable uses the session's token and makes the key active. Every key write carries that token. A key made while the first read is running keeps its secret on screen. Key fields carrying markup appear as text. Unsafe key IDs are never shown or sent. The secret stays out of the console.")


def ended_session_keys(run, page):
    mine = [k["id"] for k in page.request.get("/v1/keys").json()["keys"]]
    if not mine:
        fail("the account has no keys for this step to hold")
    show(page, "Account")
    page.evaluate("window.__holdKind('keys')")
    page.get_by_role("button", name="Refresh keys").click()
    until(page, "window.__held > 0")
    page.evaluate("window.__hold = null")
    start = page.request.get("/auth/self-service/logout/browser")
    if start.status != 200:
        fail(f"the test's own logout flow answered {start.status}")
    end = page.request.get("/auth/self-service/logout?token=" + start.json()["logout_token"])
    if end.status not in (200, 204):
        fail(f"the test's own logout answered {end.status}")
    heading(page, "Sign in")
    expect(status_line(page)).to_have_text("your session ended; sign in again")
    next_account(page)
    page.evaluate("window.__release()")
    until(page, "window.__consumed > 0")
    page.evaluate("new Promise((done) => setTimeout(done, 0))")
    show(page, "Account")
    for key in mine:
        if page.get_by_role("row").filter(has_text=key).count():
            fail(f"after a 401 ended one session and another account signed in, the page shows the first account's key {key}")
    passed("a key list read in flight when a 401 ends the session never reaches the next account to sign in")


def a_withdraw_key_is_shown_as_able_to_withdraw(run, page):
    settled(page)
    show(page, "Account")
    made = {}
    for scope in ("read", "trade"):
        page.get_by_label("Scope").select_option(scope)
        write(page, page.get_by_role("button", name="Create key"))
        shown = page.get_by_label("Key id")
        for earlier in made.values():
            expect(shown).not_to_have_text(earlier)
        expect(shown).to_have_text(re.compile(r"^[0-9a-f]{32}$"))
        made[scope] = shown.inner_text().strip()
    listing = {k["id"]: (k.get("permissions"), k.get("withdraw")) for k in page.request.get("/v1/keys").json()["keys"]}
    want = {made["read"]: (["read"], False), made["trade"]: (["read", "trade"], False)}
    if {id: listing.get(id) for id in want} != want:
        fail(f"GET /v1/keys lists the page's read and trade keys as {listing}, not with their permissions and withdraw false")
    expect(page.get_by_role("table", name="API keys").get_by_role("columnheader", name="Permissions", exact=True)).to_have_count(1)
    cell = lambda id: page.get_by_role("row").filter(has_text=id).get_by_label("Permissions")
    page.get_by_role("button", name="Refresh keys").click()
    expect(cell(made["read"])).to_have_text("read")
    expect(cell(made["trade"])).to_have_text("read, trade")

    upgraded, both, marked = "cd" * 16, "ef" * 16, "9a" * 16
    state = {"upgraded": False}

    def listed(route):
        if route.request.method != "GET":
            route.continue_()
            return
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        body["keys"].append({"id": upgraded, "scope": "read", "permissions": ["read", "withdraw"] if state["upgraded"] else ["read"],
                             "withdraw": state["upgraded"], "ranges": ["192.0.2.0/24"] if state["upgraded"] else [], "state": "active", "addresses": []})
        body["keys"].append({"id": both, "scope": "trade", "permissions": ["read", "trade", "withdraw"], "withdraw": True,
                             "ranges": ["198.51.100.0/24"], "state": "active", "addresses": []})
        body["keys"].append({"id": marked, "scope": "read", "permissions": ["read", SCRIPT], "withdraw": False,
                             "ranges": [], "state": "active", "addresses": []})
        route.fulfill(status=200, headers={"Cache-Control": "no-store"}, json=body)

    keys = re.compile(r".*/v1/keys$")
    routed = routes.hold(page, keys, listed)
    page.get_by_role("button", name="Refresh keys").click()
    expect(cell(upgraded)).to_have_text("read")
    expect(cell(both)).to_have_text("read, trade, withdraw")
    expect(page.get_by_role("row").filter(has_text=both)).to_contain_text("198.51.100.0/24")
    expect(cell(marked)).to_have_text(f"read, {SCRIPT}")
    state["upgraded"] = True
    page.get_by_role("button", name="Refresh keys").click()
    expect(cell(upgraded)).to_have_text("read, withdraw")
    expect(page.get_by_role("row").filter(has_text=upgraded)).to_contain_text("192.0.2.0/24")
    expect(cell(made["read"])).to_have_text("read")
    expect(cell(made["trade"])).to_have_text("read, trade")
    if page.evaluate("window.__pwned === 1"):
        fail("a permission carrying markup ran it")
    routes.release(page, keys, routed)
    passed("a_withdraw_key_is_shown_as_able_to_withdraw: the list names each key's permissions and withdraw; the page shows read, read, trade, read, withdraw and read, trade, withdraw in words with each key's ranges, a key upgraded to withdraw shows withdraw on the next read, and a permission carrying markup appears as text")
    a_pending_withdraw_grant_is_shown_as_pending(page, made)


def a_pending_withdraw_grant_is_shown_as_pending(page, made):
    granting, narrowing = "7b" * 16, "8c" * 16
    state = {"archived": False}

    def listed(route):
        if route.request.method != "GET":
            route.continue_()
            return
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        if state["archived"]:
            body["keys"].append({"id": granting, "scope": "read", "permissions": ["read", "withdraw"], "withdraw": True, "pending": None,
                                 "ranges": ["192.0.2.0/24"], "state": "active", "addresses": []})
            body["keys"].append({"id": narrowing, "scope": "read", "permissions": ["read"], "withdraw": False, "pending": None,
                                 "ranges": [], "state": "active", "addresses": []})
        else:
            body["keys"].append({"id": granting, "scope": "read", "permissions": ["read"], "withdraw": False,
                                 "pending": {"permissions": ["read", "withdraw"], "withdraw": True, "ranges": ["192.0.2.0/24"]},
                                 "ranges": [], "state": "active", "addresses": []})
            body["keys"].append({"id": narrowing, "scope": "read", "permissions": ["read"], "withdraw": False,
                                 "pending": {"permissions": ["read"], "withdraw": False, "ranges": []},
                                 "ranges": [], "state": "active", "addresses": []})
        route.fulfill(status=200, headers={"Cache-Control": "no-store"}, json=body)

    listing = page.request.get("/v1/keys").json()["keys"]
    pending = {k["id"]: k.get("pending", "absent") for k in listing if k["id"] in made.values()}
    if pending != {id: None for id in made.values()}:
        fail(f"GET /v1/keys lists the page's keys with pending {pending}, not with pending null")
    cell = lambda id: page.get_by_role("row").filter(has_text=id).get_by_label("Permissions")
    keys = re.compile(r".*/v1/keys$")
    routed = routes.hold(page, keys, listed)
    page.get_by_role("button", name="Refresh keys").click()
    expect(cell(granting)).to_have_text("read (pending: read, withdraw)")
    expect(cell(narrowing)).to_have_text("read (pending: read)")
    expect(cell(made["read"])).to_have_text("read")
    expect(cell(made["trade"])).to_have_text("read, trade")
    state["archived"] = True
    page.get_by_role("button", name="Refresh keys").click()
    expect(cell(granting)).to_have_text("read, withdraw")
    expect(cell(narrowing)).to_have_text("read")
    routes.release(page, keys, routed)
    passed("a_pending_withdraw_grant_is_shown_as_pending: the list says pending null for keys with no change on the way; a key whose withdraw grant waits for archival shows read (pending: read, withdraw), a narrowing change shows read (pending: read), and once archived the key shows read, withdraw with no pending words")


def stale_key(run, page):
    settled(page)
    show(page, "Account")
    page.evaluate("window.__holdKind('write')")
    page.get_by_label("Scope").select_option("read")
    write(page, page.get_by_role("button", name="Create key"))
    until(page, "window.__held > 0")
    page.evaluate("window.__hold = null")
    page.get_by_role("button", name="Sign out").click()
    heading(page, "Sign in")
    next_account(page)
    page.evaluate("window.__release()")
    until(page, "window.__consumed > 0")
    page.evaluate("new Promise((done) => setTimeout(done, 0))")
    if page.get_by_label("Key secret").count() or page.get_by_text("this is shown once; store it now").count():
        fail("a key created by the account that signed out was shown to the next account to sign in, with its secret")
    show(page, "Account")
    page.get_by_role("button", name="Refresh keys").click()
    expect(page.get_by_role("row").filter(has_text=re.compile(r"[0-9a-f]{32}"))).to_have_count(0)
    passed("a key creation still in flight at sign-out is dropped: the next account to sign in never sees its id or secret")


def double_clicks(run, page):
    settled(page)
    before = len([r for r in run.requests if r.method == "DELETE" and r.url == BASE + "/v1/orders"])
    show(page, "Trade")
    page.get_by_role("button", name="Cancel all").click()
    page.evaluate("window.__holdKind('write')")
    page.get_by_role("button", name=re.compile(r"^Yes, cancel")).dblclick()
    expect(status_line(page)).to_contain_text("wait for your last request's answer")
    sent = len([r for r in run.requests if r.method == "DELETE" and r.url == BASE + "/v1/orders"]) - before
    page.evaluate("window.__hold = null; window.__release()")
    expect(status_line(page)).to_contain_text("cancelled")
    if sent != 1:
        fail(f"a double click on Cancel all sent {sent} writes while the first was unanswered, not one")
    settled(page)
    passed("a double click on Cancel all's Yes sends one write: a write control waits for its answer")


def busy_while_writing(run, page):
    settled(page)
    faucets = lambda: len([r for r in run.requests if r.method == "POST" and r.url == BASE + "/v1/faucet"])
    page.evaluate("window.__holdKind('write')")
    cancel_all(page)
    until(page, "window.__held > 0")
    expect(page.locator("#app")).to_have_attribute("aria-busy", "true")
    before = faucets()
    page.get_by_role("button", name="Claim faucet").click()
    expect(status_line(page)).to_contain_text("wait for your last request's answer")
    if faucets() != before:
        fail("a write was sent while the page's last write was still running")
    page.evaluate("window.__hold = null; window.__release()")
    settled(page)
    write(page, page.get_by_role("button", name="Claim faucet"))
    expect(status_line(page)).to_contain_text("faucet")
    if faucets() != before + 1:
        fail(f"once the page was settled, a click sent {faucets() - before} faucet writes, not one")
    settled(page)
    passed("the page is aria-busy while a write and its refresh run: a click then sends nothing and says so, and once it is settled the next write goes out")


def until(page, condition):
    deadline = time.monotonic() + 30
    while not page.evaluate(condition):
        if time.monotonic() > deadline:
            explain(page)
            fail(f"the page never reached {condition} within 30 s")
        page.wait_for_timeout(50)


def explain(page):
    run = WATCHED[0] if WATCHED else None
    try:
        holds = page.evaluate("({__hold: window.__hold, __held: window.__held, __consumed: window.__consumed, __holdSend: window.__holdSend, __sendHeld: window.__sendHeld, __sendConsumed: window.__sendConsumed})")
    except Exception as e:
        holds = {"unreadable": e}
    try:
        status = page.get_by_role("status").inner_text(timeout=2000)
    except Exception as e:
        status = f"unreadable: {e}"
    records = sorted(run.timeline.values(), key=lambda r: r["at"]) if run else []
    for line in waits.describe(records, time.monotonic(), status, holds, run.console if run else []):
        print(f"WAITED: {line}", flush=True)


def next_account(page):
    email = f"page-{secrets.token_hex(6)}@example.test"
    password = secrets.token_urlsafe(18)
    page.get_by_role("button", name="Create an account").click()
    heading(page, "Sign up")
    page.get_by_label("Email").fill(email)
    page.get_by_label("Password").fill(password)
    page.get_by_role("button", name="Sign up").click()
    heading(page, "Verify your email")
    verify(page, mail_codes(email, 1)[-1])
    sign_in(page, email, password)
    heading(page, "Second factor")
    secret = page.get_by_label("Authenticator secret").inner_text().strip()
    step = step_after(0)
    page.get_by_label("Code").fill(totp(secret, step))
    page.get_by_role("button", name="Enrol").click()
    heading(page, "Trading")
    expect(history_items(page, "Account opened")).to_have_count(1)
    show(page, "Trade")
    return email, password, secret, step


PASSWORD_CHANGED = "your password is changed"
PASSWORDS_DIFFER = "The two new passwords are not the same; type the same new password twice."
PASSWORD_REFRESH = "To change your password, sign in again: a password change needs a sign-in from the last few minutes."
PASSWORD_UNKNOWN = "The answer could not be read, so the change may have gone through. When you next sign in, try the new password first, then the old one."
PASSWORD_CHANGED_BUT = "your password is changed, but "
PASSWORD_DONE = "your password is changed; your other signed-in sessions are signed out; your API keys still work"
SETTINGS_SUBMIT = re.compile(r".*/auth/self-service/settings\?flow=.*")
SETTINGS_START = re.compile(r".*/auth/self-service/settings/browser$")
MARKETS = re.compile(r".*/v1/markets$")
PUBLIC_BOARD = re.compile(r".*/v1/leaderboard(\?[^/]*)?$")
KEYS = re.compile(r".*/v1/keys$")
SESSION_READ = re.compile(r".*/v1/session$")


def password_fields(page):
    return [page.get_by_label(name, exact=True).input_value() for name in ("New password", "Repeat the new password")]


def enrolled_account(page):
    email = f"page-{secrets.token_hex(6)}@example.test"
    password = secrets.token_urlsafe(18)
    page.goto("/")
    heading(page, "Sign in")
    page.get_by_role("button", name="Create an account").click()
    heading(page, "Sign up")
    page.get_by_label("Email").fill(email)
    page.get_by_label("Password").fill(password)
    page.get_by_role("button", name="Sign up").click()
    heading(page, "Verify your email")
    verify(page, mail_codes(email, 1)[-1])
    sign_in(page, email, password)
    heading(page, "Second factor")
    secret = page.get_by_label("Authenticator secret").inner_text().strip()
    step = step_after(0)
    page.get_by_label("Code").fill(totp(secret, step))
    page.get_by_role("button", name="Enrol").click()
    heading(page, "Trading")
    return email, password, secret, step


def password_form(page, new, again):
    heading(page, "Change password")
    page.get_by_label("New password", exact=True).fill(new)
    page.get_by_label("Repeat the new password", exact=True).fill(again)
    write(page, page.get_by_role("button", name="Change password"))


def open_password_change(page):
    heading(page, "Trading")
    show(page, "Account")
    write(page, page.get_by_role("button", name="Change password"))
    heading(page, "Change password")


def settings_posts(run, start):
    return [r for r in run.requests[start:] if r.method == "POST" and SETTINGS_SUBMIT.fullmatch(r.url)]


def kept_out(run, page, words):
    for secret in words:
        if any(secret in r.url for r in run.requests):
            fail("a password reached a request URL")
        if any(secret in line for line in run.console):
            fail("a password reached the browser console")
    stored = page.evaluate("JSON.stringify([Object.keys(localStorage), Object.keys(sessionStorage)])")
    if stored != "[[],[]]":
        fail(f"the page stored something in the browser: {stored}")


def authenticated_at(page):
    answer = page.request.get("/auth/sessions/whoami")
    if answer.status != 200:
        fail(f"whoami from a signed-in browser answered {answer.status}")
    return calendar.timegm(time.strptime(answer.json()["authenticated_at"][:19], "%Y-%m-%dT%H:%M:%S"))


def password_change(run):
    ctx, page = run.context()
    email, password, secret, step = enrolled_account(page)
    other_ctx, other = run.context()
    other.goto("/")
    sign_in(other, email, password)
    step = second_factor(other, secret, step)
    other_sent, other_reads = {}, []
    other.on("request", lambda r: other_sent.__setitem__(id(r), time.monotonic()))
    other.on("response", lambda r: other_reads.append((other_sent.get(id(r.request), 0.0), r.status)) if r.request.method == "GET" and "/v1/" in r.url and not MARKETS.match(r.url) and not PUBLIC_BOARD.match(r.url) else None)
    show(page, "Account")
    page.get_by_label("Scope").select_option("trade")
    write(page, page.get_by_role("button", name="Create key"))
    expect(page.get_by_text("this is shown once; store it now")).to_be_visible()
    key = {"id": page.get_by_label("Key id").inner_text().strip(), "secret": page.get_by_label("Key secret").inner_text().strip()}

    open_password_change(page)
    start = len(run.requests)
    password_form(page, "first-" + password, "second-" + password)
    expect(page.get_by_role("alert")).to_have_text(PASSWORDS_DIFFER)
    if settings_posts(run, start):
        fail("two different new passwords were sent to Kratos")
    passed("password_change_refuses_two_different_new_passwords_before_any_request: the page says so and sends no settings submission")

    typed = secrets.token_urlsafe(18)
    page.route(SETTINGS_START, lambda route: route.abort())
    start = len(run.requests)
    password_form(page, typed, typed)
    expect(status_line(page)).to_have_text("the exchange is not answering; try again shortly")
    expect(page.get_by_role("alert")).to_have_text("")
    page.unroute(SETTINGS_START)
    if password_fields(page) != [typed, typed]:
        fail("a flow that could not start cleared the typed passwords")
    if settings_posts(run, start):
        fail("a password change whose flow could not start was submitted")
    passed("password_change_clears_an_earlier_alert_and_keeps_the_fields_when_the_flow_cannot_start: the mismatch alert is gone, the outage words show, both fields keep what was typed, and nothing is submitted")

    for weak, words in (("abc", "at least 8 characters"), (email, "too similar")):
        start = len(run.requests)
        password_form(page, weak, weak)
        expect(page.get_by_role("alert")).to_contain_text(words)
        if len(settings_posts(run, start)) != 1:
            fail("a new password Kratos refuses was not sent exactly once")
        heading(page, "Change password")
    passed("password_change_shows_kratos_password_rules_as_text: a 3-character password and the email as password show Kratos's own rule and stay on the screen")

    page.route(SETTINGS_SUBMIT, lambda route: route.fulfill(status=429, headers={"Cache-Control": "no-store"}, json={"code": "rate", "message": "too many requests"}))
    new = secrets.token_urlsafe(18)
    password_form(page, new, new)
    expect(page.get_by_role("alert")).to_have_text("too many requests; wait a moment")
    page.unroute(SETTINGS_SUBMIT)
    heading(page, "Change password")
    passed("password_change_shows_a_429_as_too_many_requests: the screen stays and says to wait")

    upstream = []
    submission_start = []
    accepted_at = []

    def answered_by_kratos(route):
        sent = time.monotonic()
        answer = route.fetch()
        try:
            state = answer.json().get("state")
        except Exception:
            state = None
        upstream.append((answer.status, state))
        if (answer.status, state) == (200, "success") and not accepted_at:
            submission_start.append(sent)
            accepted_at.append(time.monotonic())

    def lose(route):
        answered_by_kratos(route)
        route.abort()

    def bad_gateway(route):
        answered_by_kratos(route)
        route.fulfill(status=502, headers={"Cache-Control": "no-store"}, body="bad gateway")

    def unreadable(route):
        answered_by_kratos(route)
        route.fulfill(status=200, headers={"Cache-Control": "no-store", "Content-Type": "application/json"}, body="{not json")

    unknown = []
    for name, handler in (("lost", lose), ("502", bad_gateway), ("unreadable 200", unreadable)):
        changed = secrets.token_urlsafe(18)
        unknown.append(changed)
        upstream.clear()
        page.route(SETTINGS_SUBMIT, handler)
        start = len(run.requests)
        password_form(page, changed, changed)
        expect(page.get_by_role("alert")).to_have_text(PASSWORD_UNKNOWN)
        page.unroute(SETTINGS_SUBMIT)
        if upstream != [(200, "success")]:
            fail(f"the {name} answer's submission was not accepted by Kratos, so the check proves nothing: {upstream}")
        if password_fields(page) != ["", ""]:
            fail(f"after a {name} answer to a password change the typed passwords stay in the form")
        if len(settings_posts(run, start)) != 1:
            fail(f"a password change answered {name} was not sent exactly once")
    passed("password_change_with_a_lost_answer_says_the_change_may_have_gone_through: Kratos accepted each submission, and with its answer dropped, replaced by a 502 or by an unreadable 200 body, the fields are empty and the alert says to try the new password first, then the old one")

    heading(other, "Sign in")
    expect(status_line(other)).to_have_text("your session ended; sign in again")
    problem = clients.other_session_reads_problem(other_reads, submission_start[0], accepted_at[0])
    if problem:
        fail(problem)
    if other.request.get("/v1/session").status != 401:
        fail("another session of the identity still reads /v1/session after the password change")

    def changed_but(route_pattern, handler, reason, screen):
        changed = secrets.token_urlsafe(18)
        page.route(route_pattern, handler)
        start = len(run.requests)
        password_form(page, changed, changed)
        expect(status_line(page)).to_have_text(PASSWORD_CHANGED_BUT + reason)
        heading(page, screen)
        page.unroute(route_pattern)
        if len(settings_posts(run, start)) != 1:
            fail("a password change was not sent exactly once")
        return changed

    unavailable = {"status": 503, "headers": {"Cache-Control": "no-store"}, "json": {"code": "unavailable", "message": "the exchange is not answering"}}
    changed_but(MARKETS, lambda route: route.fulfill(**unavailable), "the exchange is restarting; you stay signed in", "Temporarily unavailable")
    heading(page, "Trading")
    expect(status_line(page)).to_have_text(PASSWORD_DONE)
    open_password_change(page)
    changed_but(KEYS, lambda route: route.abort(), "the keys could not be read; refresh to try again", "Trading")
    open_password_change(page)
    new = changed_but(SESSION_READ, lambda route: route.fulfill(status=401, headers={"Cache-Control": "no-store"}, json={"code": "session", "message": "no active session"}),
                      "your session ended; sign in again", "Sign in")
    page.reload()
    heading(page, "Trading")
    passed("password_change_that_cannot_reopen_trading_says_both_facts: when /v1/markets answers 503, the keys read fails or a session read answers 401 right after the change, the status says the password is changed and what failed, on the screen that failure leaves (Temporarily unavailable, Trading, Sign in), never the success line alone; after the 503 the page reopens Trading by itself with the success words")
    if page.request.get("/v1/session").status != 200:
        fail("the session that changed the password no longer reads /v1/session")
    status, answer = signed(key, "GET", "/v1/balance")
    if status != 200:
        fail(f"the API key made before the password change answered {status}: {answer}")
    new = secrets.token_urlsafe(18)
    open_password_change(page)
    password_form(page, new, new)
    heading(page, "Trading")
    expect(status_line(page)).to_have_text(PASSWORD_DONE)
    other_ctx.close()
    passed("password_change_signs_out_the_other_sessions_and_keeps_this_one: the identity's other signed-in page shows Sign in and 'your session ended; sign in again' at its first read after Kratos accepted the change, the changing session keeps reading /v1/session, the API key made before the change still answers 200, and the status says so")

    page.get_by_role("button", name="Sign out").click()
    heading(page, "Sign in")
    sign_in(page, email, password)
    expect(page.get_by_role("alert")).to_contain_text("credentials are invalid")
    page.get_by_label("Password").fill(new)
    page.get_by_role("button", name="Sign in").click()
    step = second_factor(page, secret, step)
    kept_out(run, page, (password, *unknown, new))
    passed("password_change_replaces_the_old_password: the old one is refused, the new one and TOTP sign in, and no password reached a URL, the console or browser storage")
    since = authenticated_at(page)
    page.close()
    return {"ctx": ctx, "email": email, "password": new, "secret": secret, "step": step, "since": since}


def password_change_stale(run, held):
    email, password, secret = held["email"], held["password"], held["secret"]
    max_age = int(os.environ["FBX_PRIVILEGED_SESSION_S"])
    deadline = held["since"] + max_age + 2
    while time.time() < deadline:
        time.sleep(1)
    page = held["ctx"].new_page()
    page.set_default_timeout(WAIT_MS)
    page.goto("/")
    open_password_change(page)
    newer = secrets.token_urlsafe(18)
    start = len(run.requests)
    password_form(page, newer, newer)
    heading(page, "Sign in")
    expect(status_line(page)).to_have_text(PASSWORD_REFRESH)
    if len(settings_posts(run, start)) != 1:
        fail("the stale password change was not sent exactly once")
    if page.request.get("/v1/balance").status != 401:
        fail("after the page asked to sign in again the old session still reads /v1/balance")
    sign_in(page, email, newer)
    expect(page.get_by_role("alert")).to_contain_text("credentials are invalid")
    page.get_by_label("Password").fill(password)
    page.get_by_role("button", name="Sign in").click()
    step = second_factor(page, secret, held["step"])
    open_password_change(page)
    password_form(page, newer, newer)
    heading(page, "Trading")
    expect(status_line(page)).to_contain_text(PASSWORD_CHANGED)
    kept_out(run, page, (password, newer))
    passed(f"password_change_with_a_stale_session_asks_to_sign_in_again: older than privileged_session_max_age ({max_age} s), Kratos refuses the change, the password stays, the page signs out and says to sign in again, and after the fresh sign-in the change succeeds")
    held["ctx"].close()
    return step


def stale_session(run, page):
    opened = session(page)["opened"]
    state = {"off_chain": 1}

    def recovered(route):
        if state["off_chain"]:
            state["off_chain"] -= 1
            route.fulfill(status=409, headers={"Cache-Control": "no-store"}, json={"code": "off_chain", "message": "that position is not on the active chain",
                                            "recovery": opened, "watermark": opened, "generation": opened["gen"]})
            return
        route.continue_()

    page.evaluate("window.__holdKind('session')")
    page.route(HISTORY, recovered)
    until(page, "window.__held > 0")
    page.evaluate("window.__hold = null")
    page.unroute(HISTORY)
    page.get_by_role("button", name="Sign out").click()
    heading(page, "Sign in")
    next_account(page)
    page.evaluate("window.__release()")
    until(page, "window.__consumed > 0")
    page.evaluate("new Promise((done) => setTimeout(done, 0))")
    start = len(run.answers)
    write(page, page.get_by_role("button", name="Claim faucet"))
    expect(page.get_by_label("USDT available")).to_have_text("10000.000000")
    refused = [a for a in run.answers[start:] if a[0] == "POST" and a[1] == BASE + "/v1/faucet" and a[2] != 200]
    if refused:
        fail(f"after a session read in flight at sign-out came back, the next account's faucet claim was refused: {refused}")
    passed("a session read still in flight at sign-out is dropped: the next account to sign in keeps its own CSRF token and its first write succeeds")


def stale_refresh(run, page):
    page.evaluate("window.__holdKind('history')")
    with page.expect_request(HISTORY):
        pass
    page.evaluate("window.__hold = null")
    page.get_by_role("button", name="Sign out").click()
    heading(page, "Sign in")
    next_account(page)
    page.evaluate("window.__release()")
    for _ in range(2):
        with page.expect_response(HISTORY):
            pass
    for text in ("Fill of order", "Faucet credit", "Order accepted"):
        if history_items(page, text).count():
            fail(f"after one account signed out and another signed in, the page shows the first account's \"{text}\" records")
    passed("a history read still in flight at sign-out is dropped: the next account to sign in on the page sees only its own records")


def refusals(run, page):
    before = len(run.requests)
    place(page, "buy", "100000.005", "0.0001")
    expect(status_line(page)).to_contain_text("price")
    place(page, "buy", "100000.00", "0")
    expect(status_line(page)).to_contain_text("size")
    if any(r.method == "POST" and r.url == BASE + "/v1/orders" for r in run.requests[before:]):
        fail("a refused amount was sent")
    passed("a price of 100000.005 and a size of 0 are refused with no request sent")


MARKETS = re.compile(r".*/v1/markets$")
UTC_TIME = r"\d{2}:\d{2}:\d{2} UTC"


def units(text, places):
    whole, _, frac = text.strip().partition(".")
    if not whole.isdigit() or len(frac) > places or (frac and not frac.isdigit()):
        fail(f"{text!r} is not a decimal with at most {places} places")
    return int(whole) * 10 ** places + int((frac + "0" * places)[:places])


def posts_after(run, before):
    return [r for r in run.requests[before:] if r.method == "POST" and r.url == BASE + "/v1/orders"]


SEND_ANYWAY = ". Send anyway to let the exchange decide."
SELL_EDGE = "the lowest sell price accepted at the last published reference is 90000.00 USDT"
BUY_EDGE = "the highest buy price accepted at the last published reference is 110000.00 USDT"


def warned(run, page, side, price_text, size_text, words, tif="GTC"):
    before = len(run.requests)
    place(page, side, price_text, size_text, tif)
    expect(status_line(page)).to_have_text("not sent yet: " + words + SEND_ANYWAY)
    expect(page.get_by_role("button", name="Send anyway")).to_be_visible()
    settled(page)
    if posts_after(run, before):
        fail(f"a {side} at {price_text} for {size_text} BTC was sent before Send anyway: the page should have warned {words!r}")
    return before


def sent_once(run, before, what):
    posts = posts_after(run, before)
    if len(posts) != 1:
        fail(f"{what}: {len(posts)} orders were sent, not one")
    return json.loads(posts[0].post_data)


def sent_plainly(run, page, side, price_text, size_text, what):
    before = len(run.requests)
    place(page, side, price_text, size_text)
    expect(status_line(page)).not_to_have_text(re.compile(r"^(not sent yet|wait for)"))
    expect(page.get_by_role("button", name="Send anyway")).to_have_count(0)
    settled(page)
    return sent_once(run, before, what)


class Switch:
    def __init__(self, page, pattern):
        self.act = None
        page.route(pattern, self.handle)

    def handle(self, route):
        act = self.act
        if act is None:
            route.fallback()
        else:
            act(route)

    def off(self):
        self.act = None


def altered(change):
    def alter(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        change(body)
        route.fulfill(response=answer, json=body)

    return alter


def accepted_line(page):
    return page.get_by_label("Accepted now", exact=True)


def price_hints(run, page):
    markets = Switch(page, MARKETS)
    balance = Switch(page, "**/v1/balance")
    orders = Switch(page, "**/v1/orders")
    settled(page)
    cancel_all(page)
    expect(page.get_by_label("USDT reserved")).to_have_text("0.000000")
    expect(page.get_by_label("Fee reserved")).to_have_text("0.000000")
    settled(page)
    real = page.request.get("/v1/markets").json()
    if real.get("accepted") != {"buy_max": "110000", "sell_min": "90000"} or real["reference"]["price"] != "100000":
        fail(f"the page check's stack has no reference of 100000.00 with its 10% band: {real}")
    expect(page.get_by_label("Reference", exact=True)).to_have_text(re.compile(r"^Reference price: 100000\.00 USDT, from " + UTC_TIME + r", as last published\.$"))
    passed("P1 the_order_form_shows_the_reference_price_and_its_time: the price panel shows the reference /v1/markets serves, with its time in UTC, as last published")

    choose_side(page, "sell")
    expect(accepted_line(page)).to_have_text("Lowest sell price accepted at the last published reference: 90000.00 USDT.")
    choose_side(page, "buy")
    expect(accepted_line(page)).to_have_text("Highest buy price accepted at the last published reference: 110000.00 USDT.")
    passed("P2 the_accepted_price_follows_the_side: a sell shows the lowest sell price accepted at the last published reference, a buy the highest buy price, from /v1/markets accepted")

    warned(run, page, "sell", "89999.99", "0.0001", "the price is too far from the reference; " + SELL_EDGE)
    warned(run, page, "buy", "110000.01", "0.0001", "the price is too far from the reference; " + BUY_EDGE)
    passed("P3 a_price_outside_the_band_warns_and_waits: a sell one tick under the lowest accepted price and a buy one tick over the highest show the refusal's sentence with the edge and Send anyway, and no order is sent")

    btc = units(page.get_by_label("BTC available").inner_text(), 8)
    most = btc // 10_000
    most_text = f"{most // 10_000}.{most % 10_000:04d}"
    choose_side(page, "sell")
    page.get_by_label("Price").fill("100000.00")
    expect(page.get_by_label("Available to spend")).to_have_text(
        f"Available: {page.get_by_label('BTC available').inner_text()} BTC. At 100000.00 USDT you can sell at most {most_text} BTC.")
    warned(run, page, "sell", "100000.00", "1", f"not enough balance; you can sell at most {most_text} BTC by your last balance read")
    passed("P4 a_size_over_the_balance_warns_and_waits: a sell of 1 BTC with less available shows not enough balance with the most it can sell and Send anyway, and no order is sent")

    place(page, "buy", "95000.00", "0.0001")
    expect(open_rows(page, "95000.00")).to_have_count(1)
    expect(page.get_by_label("USDT reserved")).to_have_text(usdt(9_500_000))
    expect(page.get_by_label("Fee reserved")).to_have_text("0.000000")
    settled(page)
    shown = page.get_by_label("USDT available").inner_text()
    reserved = units(page.get_by_label("USDT reserved").inner_text(), 6)
    available = units(shown, 6)
    fee = int(real["taker_fee_micros"])
    choose_side(page, "buy")
    page.get_by_label("Price").fill("95000.00")
    lots = min((available - fee) // 9_500_000, int(real["max_lots"]))
    expect(page.get_by_label("Available to spend")).to_have_text(
        f"Available: {shown} USDT. At 95000.00 USDT you can buy at most {lots // 10_000}.{lots % 10_000:04d} BTC.")
    with_reserved = min((available + reserved - fee) // 9_500_000, int(real["max_lots"]))
    if with_reserved == lots:
        fail("the resting buy's reserve is too small to tell the available balance from the total")
    passed(f"P5 the_available_balance_excludes_reserved_funds: once the resting buy's entry batch seals and its fee reserve comes back, with {reserved} micro-USDT reserved by it, the panel shows the available {shown} USDT and the most it can buy is floor((available - fee) / price) lots")

    place(page, "buy", "1.00", "0.0001")
    expect(page.get_by_label("Order note", exact=True)).to_have_text("No sell can match this price now: " + SELL_EDGE + ".")
    expect(status_line(page)).to_contain_text("accepted as order")
    expect(open_rows(page, "1.00")).to_have_count(1)
    place(page, "sell", "120000.00", "0.0001")
    expect(page.get_by_label("Order note", exact=True)).to_have_text("No buy can match this price now: " + BUY_EDGE + ".")
    expect(status_line(page)).to_contain_text("accepted as order")
    expect(open_rows(page, "120000.00")).to_have_count(1)
    choose_side(page, "buy")
    page.get_by_label("Price").fill("100000.00")
    expect(page.get_by_label("Order note", exact=True)).to_have_text("")
    passed("P6 an_order_that_cannot_fill_now_is_sent_with_a_note: a buy at 1.00 says no sell can match it and a sell at 120000.00 says no buy can match it; both are sent and accepted, as the engine accepts them")
    cancel_all(page)
    expect(open_rows(page, "120000.00")).to_have_count(0)

    state = {"stale": True}

    def wide(body):
        if state["stale"]:
            body["accepted"] = {"buy_max": "200000", "sell_min": "1"}

    def sent(route):
        if route.request.method == "POST":
            state["stale"] = False
        route.continue_()

    markets.act = altered(wide)
    expect(accepted_line(page)).to_have_text("Highest buy price accepted at the last published reference: 200000.00 USDT.")
    orders.act = sent
    order = sent_plainly(run, page, "sell", "89999.99", "0.0001", "a sell inside a stale too-wide band")
    expect(status_line(page)).to_have_text("rejected: the price is too far from the reference; " + SELL_EDGE)
    orders.off()
    markets.off()
    if order["price"] != 8_999_999:
        fail(f"the sell was not sent as typed: {order}")
    passed("P7 the_server_stays_the_authority: with the page holding a stale too-wide band the sell is sent with no warning, the server refuses it collar, and the page shows the refusal with the fresh edge")

    def none(body):
        body["reference"] = None
        body["accepted"] = None

    markets.act = altered(none)
    expect(page.get_by_label("Reference", exact=True)).to_have_text("Reference price: none published; the exchange refuses orders while it has none.")
    expect(accepted_line(page)).to_have_text("No accepted prices are published.")
    markets.off()
    expect(page.get_by_label("Reference", exact=True)).to_have_text(re.compile(r"^Reference price: 100000\.00 USDT"))
    settled(page)
    passed("P8 no_reference_is_said_in_words: a markets answer with no reference shows none published and no accepted prices")

    def narrow(body):
        body["accepted"] = {"buy_max": "101000", "sell_min": "99000"}

    markets.act = altered(narrow)
    choose_side(page, "sell")
    expect(accepted_line(page)).to_have_text("Lowest sell price accepted at the last published reference: 99000.00 USDT.")
    before = warned(run, page, "sell", "95000.00", "0.0001",
                    "the price is too far from the reference; the lowest sell price accepted at the last published reference is 99000.00 USDT")
    write(page, page.get_by_role("button", name="Send anyway"))
    expect(status_line(page)).to_contain_text("accepted as order")
    settled(page)
    markets.off()
    order = sent_once(run, before, "Send anyway on a stale too-narrow band")
    if (order["side"], order["price"], order["lots"]) != ("sell", 9_500_000, 1):
        fail(f"Send anyway did not send the order unchanged: {order}")
    cancel_all(page)
    settled(page)
    passed("P9 send_anyway_lets_the_server_accept: with a stale too-narrow band the sell at 95000.00 warns; Send anyway sends it once, unchanged, and the server accepts it")

    choose_side(page, "sell")
    expect(accepted_line(page)).to_have_text("Lowest sell price accepted at the last published reference: 90000.00 USDT.")
    before = warned(run, page, "sell", "89999.99", "0.0001", "the price is too far from the reference; " + SELL_EDGE)
    write(page, page.get_by_role("button", name="Send anyway"))
    expect(status_line(page)).to_have_text("rejected: the price is too far from the reference; " + SELL_EDGE)
    settled(page)
    sent_once(run, before, "Send anyway on a sell under the real band")
    passed("P10 send_anyway_shows_the_servers_refusal: a sell under the real band warns; Send anyway sends it once and the page shows the server's collar refusal with the edge")

    def capped(body):
        body["limits"]["cost"]["max"] = "50"

    markets.act = altered(capped)
    for side in ("buy", "sell"):
        choose_side(page, side)
        page.get_by_label("Price").fill("100000.00")
        expect(page.get_by_label("Available to spend")).to_have_text(re.compile(r"At 100000\.00 USDT you can " + side + r" at most 0\.0005 BTC\.$"))
        warned(run, page, side, "100000.00", "0.0006",
               "the order's value (price times size) is above the market's limit; at 100000.00 USDT the most is 0.0005 BTC")
        sent_plainly(run, page, side, "100000.00", "0.0005", f"a {side} at the value limit")
        cancel_all(page)
        settled(page)
    markets.off()
    passed("P11 the_most_lots_keeps_to_the_value_limit_on_both_sides: with a value limit of 50 USDT, at 100000.00 the most is 0.0005 BTC for a buy and a sell; 0.0005 BTC is sent with no warning and 0.0006 BTC warns, each side")

    def ranged(body):
        body["limits"]["price"] = {"min": "1000", "max": "200000"}

    markets.act = altered(ranged)
    choose_side(page, "buy")
    page.get_by_label("Price").fill("999.99")
    expect(page.get_by_label("Available to spend")).to_have_text(re.compile(r"999\.99 USDT is outside the market's allowed range, 1000\.00 to 200000\.00 USDT\.$"))
    warned(run, page, "buy", "999.99", "0.0001", "the price is outside the market's allowed range, 1000.00 to 200000.00 USDT")
    page.get_by_label("Price").fill("1000.00")
    expect(page.get_by_label("Available to spend")).to_have_text(re.compile(r"At 1000\.00 USDT you can buy at most "))
    sent_plainly(run, page, "buy", "1000.00", "0.0001", "a buy at the lowest allowed price")
    cancel_all(page)
    settled(page)
    markets.off()
    passed("P12 a_price_outside_the_limits_warns_with_the_range: a buy at 999.99 under a 1000.00 lowest price names the range in the panel and warns with it; 1000.00 is sent with no warning")

    balance.act = lambda route: route.fulfill(status=500, headers={"Cache-Control": "no-store"}, json={"code": "internal", "message": "test"})
    expect(page.get_by_label("Available to spend")).to_have_text("")
    sent_plainly(run, page, "sell", "100000.00", "1", "a sell of 1 BTC with no balance read")
    expect(status_line(page)).to_contain_text("rejected: not enough balance")
    balance.off()
    expect(page.get_by_label("Available to spend")).not_to_have_text("")
    settled(page)
    passed("P13 a_failed_balance_read_stops_no_order: with /v1/balance failing the balance line empties and a sell of 1 BTC is sent with no funds warning; the server refuses it funds")

    markets.act = lambda route: route.abort()
    expect(page.get_by_label("Reference", exact=True)).to_have_text("Prices not current.")
    sent_plainly(run, page, "sell", "89999.99", "0.0001", "a sell under the band with no markets read")
    expect(status_line(page)).to_contain_text("rejected: the price is too far from the reference")
    markets.off()
    expect(page.get_by_label("Reference", exact=True)).to_have_text(re.compile(r"^Reference price: 100000\.00 USDT"))
    settled(page)
    passed("P14 a_markets_network_error_says_prices_not_current: with /v1/markets aborted the panel says Prices not current. and a sell under the band is sent with no band warning; the server refuses it collar")

    collar = "the price is too far from the reference; " + SELL_EDGE
    before = warned(run, page, "sell", "89999.99", "0.0001", collar)
    choose_tif(page, "IOC")
    expect(status_line(page)).not_to_have_text(re.compile(r"^not sent yet"))
    expect(page.get_by_role("button", name="Send anyway")).to_have_count(0)
    settled(page)
    if posts_after(run, before):
        fail("choosing IOC after a warning sent an order")
    before = warned(run, page, "sell", "89999.99", "0.0001", collar, tif="IOC")
    write(page, page.get_by_role("button", name="Send anyway"))
    expect(status_line(page)).to_have_text("rejected: " + collar)
    settled(page)
    order = sent_once(run, before, "Send anyway after choosing IOC and placing again")
    if order["tif"] != "ioc":
        fail(f"the order placed after choosing IOC was not IOC: {order}")
    passed("P15 an_edit_to_time_in_force_clears_the_warning: choosing IOC after a warning clears it and its Send anyway and sends nothing; placed again it warns, and Send anyway sends ioc")

    before = warned(run, page, "sell", "89999.99", "0.0001", collar)
    page.evaluate("document.querySelector('input[name=\"tif\"][value=\"IOC\"]').checked = true")
    write(page, page.get_by_role("button", name="Send anyway"))
    expect(status_line(page)).to_have_text("rejected: " + collar)
    settled(page)
    order = sent_once(run, before, "Send anyway with the form changed without an input event")
    if order["tif"] != "ioc":
        fail(f"Send anyway did not send the time in force the form shows: {order}")
    passed("P16 send_anyway_sends_what_the_form_shows: with time in force set to IOC after a warning and no input event, Send anyway sends ioc")

    held = []
    settled(page)
    markets.act = held.append
    balance.act = held.append
    since = re.compile(r"Out of date since " + UTC_TIME + r"\.$")
    expect(page.get_by_label("Reference", exact=True)).to_have_text(re.compile(r"^Reference price: 100000\.00 USDT, from " + UTC_TIME + r", as last published\. Out of date since " + UTC_TIME + r"\.$"))
    expect(page.get_by_label("Available to spend")).to_have_text(re.compile(r"Balances out of date since " + UTC_TIME + r"\.$"))
    expect(page.get_by_label("Balance freshness")).to_have_text(re.compile(r"^Balances out of date since " + UTC_TIME + r"\.$"))
    expect(page.get_by_label("Pre-check")).to_have_text("Pre-check not running for prices and your balance: an order is sent without it, and the exchange decides.")
    markets.off()
    balance.off()
    expect(page.get_by_label("Reference", exact=True)).not_to_have_text(since)
    expect(page.get_by_label("Available to spend")).not_to_have_text(re.compile(r"out of date"))
    expect(page.get_by_label("Balance freshness")).to_have_text("")
    expect(page.get_by_label("Pre-check")).to_have_text("")
    settled(page)
    passed(f"P17 old_reads_are_said_out_of_date: with {len(held)} markets and balance reads held off, once the last reads were older than BALANCE_FRESH_MS the reference and balances said out of date since their time and the pre-check said it was not running; fresh reads cleared both")

    for left in ("95000.00", "94000.00", "93000.00"):
        place(page, "buy", left, "0.0001")
        expect(open_rows(page, left)).to_have_count(1)
    settled(page)

    here = page.url
    late = {"open": None, "load": None, "history": None}

    def open_read(route):
        if late["open"] is None:
            late["open"] = route
        else:
            route.fallback()

    def load(route):
        if late["load"] is None and late["open"] is not None and route.request.resource_type == "document":
            late["load"] = route
            late["open"].fallback()
        else:
            route.fallback()

    def old_history(route):
        if late["load"] is not None and late["history"] is None:
            late["history"] = route.request.url.removeprefix(BASE)
            late["load"].fallback()
        route.fallback()

    open_reads = re.compile(r".*/v1/orders/open$")
    page.route(open_reads, open_read)
    page.route(HISTORY, old_history)
    reloaded = lambda url: url == here
    page.route(reloaded, load)
    deadline = time.monotonic() + 30
    while late["open"] is None:
        if time.monotonic() > deadline:
            fail("the page's poll read no open orders within 30 s")
        page.wait_for_timeout(100)
    sent = []
    network = page.context.new_cdp_session(page)
    network.on("Network.requestWillBeSent", lambda event: sent.append(event))
    network.send("Network.enable")
    page.reload()
    heading(page, "Trading")
    page.unroute(open_reads, open_read)
    page.unroute(HISTORY, old_history)
    page.unroute(reloaded, load)
    if late["history"] is None:
        fail("the page before the reload read no history while the reload's document waited")
    deadline = time.monotonic() + 30
    while True:
        loads = [i for i, e in enumerate(sent) if e.get("type") == "Document"]
        if len(loads) > 1:
            fail(f"one reload loaded {len(loads)} documents")
        document = sent[loads[0]]["loaderId"] if loads else None
        later = sent[loads[0] + 1:] if loads else []
        stale = [e["request"]["url"].removeprefix(BASE) for e in later if e["loaderId"] != document]
        after = [e["request"]["url"].removeprefix(BASE) for e in later if e["loaderId"] == document]
        history = next((i for i, u in enumerate(after) if u.startswith("/v1/history")), None)
        if history is not None:
            break
        if time.monotonic() > deadline:
            fail(f"after a reload the page read no history within 30 s: {after}")
        page.wait_for_timeout(100)
    network.detach()
    if late["history"] not in stale:
        fail(f"the history read the page before the reload sent, {late['history']}, was not sent after the reload's document: {stale}")
    reads = after[:history].count("/v1/markets")
    if reads != 1:
        fail(f"a page start read /v1/markets {reads} times before its first history read, not once: {after[:history + 1]}")
    settled(page)
    passed(f"P18 a_page_start_reads_markets_once: after a reload the start reads /v1/markets once, shared by the market line and the price panel, and the history read the page before it sent after the reload's document, {late['history']}, is not the start's: {after[:history + 1]}")


def csrf(run, page):
    page.wait_for_timeout(1500)
    token = session(page)["csrf"]
    origin = BASE
    cases = [({"Origin": origin}, "no token"), ({"Origin": origin, "X-CSRF-Token": "0" * 64}, "a wrong token"),
             ({"Origin": "http://evil.example", "X-CSRF-Token": token}, "a wrong Origin")]
    for headers, what in cases:
        answer = page.request.delete("/v1/orders/1", headers=headers)
        if answer.status != 403 or answer.json().get("code") != "csrf":
            fail(f"a write with {what} answered {answer.status}: {answer.text()}")
    answer = page.request.delete("/v1/orders/1", headers={"Origin": origin, "X-CSRF-Token": token})
    if answer.status == 403:
        fail(f"a write with the token and the page origin was refused: {answer.text()}")

    state = {"rotate": True}

    def rotate(route):
        if not state["rotate"]:
            route.continue_()
            return
        state["rotate"] = False
        answer = rewritable(route)
        if answer is None:
            state["rotate"] = True
            return
        body = answer.json()
        body["csrf"] = "0" * 64
        route.fulfill(response=answer, json=body)

    page.route("**/v1/session", rotate)
    page.reload()
    heading(page, "Trading")
    row = open_rows(page, "94000.00")
    target = BASE + "/v1/orders/" + re.search(r"order (\d+)", row.inner_text()).group(1)
    write(page, row.get_by_role("button", name="Cancel"))
    expect(open_rows(page, "94000.00")).to_have_count(0)
    deletes = [r for r in run.requests if r.method == "DELETE" and r.url == target]
    if len(deletes) != 2:
        fail(f"after a definite 403 csrf the cancel was sent {len(deletes)} times, not twice")

    state["rotate"] = True
    page.reload()
    heading(page, "Trading")
    row = open_rows(page, "95000.00")
    order = re.search(r"order (\d+)", row.inner_text()).group(1)
    target = BASE + "/v1/orders/" + order
    calls = {"n": 0}

    def lose_retry(route):
        calls["n"] += 1
        if calls["n"] == 1:
            route.continue_()
            return
        route.fetch()
        route.abort()

    page.route(target, lose_retry)
    page.wait_for_timeout(1500)
    write(page, row.get_by_role("button", name="Cancel"))
    expect(status_line(page)).to_contain_text("outcome unknown")
    polls = len([r for r in run.requests if r.url == BASE + "/v1/orders/open"])
    deadline = time.monotonic() + 30
    while len([r for r in run.requests if r.url == BASE + "/v1/orders/open"]) < polls + 2:
        if time.monotonic() > deadline:
            fail("the page stopped reading open orders after a lost cancel")
        page.wait_for_timeout(100)
    expect(open_rows(page, "95000.00")).to_have_count(0)
    expect(status_line(page)).to_contain_text(f"order {order} cancel: outcome unknown")
    expect(status_line(page)).to_contain_text("the cancel is not sent again")
    if calls["n"] != 2:
        fail(f"a cancel whose retry lost its answer was sent {calls['n']} times, not twice")
    page.unroute(target)
    page.unroute("**/v1/session")
    passed("writes from the test with no token, a wrong token or a wrong Origin are 403 csrf; the page retries a cancel once after a definite 403 csrf, and never again when that retry's answer is lost; its status keeps naming the order as outcome unknown after the list drops it")


def cancel_refusal_keeps_status(page):
    settled(page)
    place(page, "buy", "70000.00", "0.0001")
    row = open_rows(page, "70000.00")
    expect(row).to_have_count(1)
    order = re.search(r"order (\d+)", row.inner_text()).group(1)
    target = BASE + "/v1/orders/" + order

    def filled(route):
        answer = route.fetch()
        if answer.status != 200:
            fail(f"the real cancel answered {answer.status}")
        route.fulfill(status=409, headers={"Cache-Control": "no-store"}, json={"code": "already_filled", "message": "stand-in"})

    page.route(target, filled)
    write(page, row.get_by_role("button", name="Cancel"))
    expect(open_rows(page, "70000.00")).to_have_count(0)
    settled(page)
    expect(status_line(page)).to_have_text("not cancelled: the order has already filled")
    page.unroute(target)
    passed("a_cancel_answered_409_keeps_its_reason_after_the_list_drops_the_order: the status line still shows not cancelled: the order has already filled once the refreshed open orders drop the order")


def cancel_queued_keeps_status(page):
    settled(page)
    place(page, "buy", "71000.00", "0.0001")
    row = open_rows(page, "71000.00")
    expect(row).to_have_count(1)
    order = re.search(r"order (\d+)", row.inner_text()).group(1)
    target = BASE + "/v1/orders/" + order

    def queued(route):
        answer = route.fetch()
        if answer.status != 200:
            fail(f"the real cancel answered {answer.status}")
        body = answer.json()
        body["reply"] = "queued"
        route.fulfill(response=answer, json=body)

    page.route(target, queued)
    write(page, row.get_by_role("button", name="Cancel"))
    expect(open_rows(page, "71000.00")).to_have_count(0)
    settled(page)
    expect(status_line(page)).to_have_text("cancel queued: it applies after this batch's outcome, unless the outcome fills the order")
    page.unroute(target)
    passed("a_queued_cancel_keeps_its_line_after_the_list_drops_the_order: the status line still shows cancel queued: it applies after this batch's outcome, unless the outcome fills the order once the refreshed open orders drop the order")


def cancel_refused_by_rate_keeps_status(page):
    settled(page)
    place(page, "buy", "72000.00", "0.0001")
    row = open_rows(page, "72000.00")
    expect(row).to_have_count(1)
    order = re.search(r"order (\d+)", row.inner_text()).group(1)
    target = BASE + "/v1/orders/" + order

    def refused(route):
        answer = route.fetch()
        if answer.status != 200:
            fail(f"the real cancel answered {answer.status}")
        route.fulfill(status=429, headers={"Cache-Control": "no-store"}, json={"code": "rate", "message": "stand-in"})

    page.route(target, refused)
    write(page, row.get_by_role("button", name="Cancel"))
    expect(open_rows(page, "72000.00")).to_have_count(0)
    settled(page)
    expect(status_line(page)).to_have_text("too many requests; wait a moment")
    page.unroute(target)
    passed("a_cancel_refused_429_keeps_its_line_after_the_list_drops_the_order: the status line still shows too many requests; wait a moment once the refreshed open orders drop the order")


def failures(run, email, password, secret, step):
    ctx, page = run.context()
    page.goto("/")
    sign_in(page, email, password + "x")
    expect(page.get_by_role("alert")).to_contain_text("credentials are invalid")
    page.get_by_label("Password").fill(password)
    page.get_by_role("button", name="Sign in").click()
    heading(page, "Authenticator code")
    page.get_by_label("Code").fill(wrong_code(secret))
    page.get_by_role("button", name="Continue").click()
    expect(page.get_by_role("alert")).to_contain_text("authentication code is invalid")
    step = step_after(step)
    page.get_by_label("Code").fill(totp(secret, step))
    page.get_by_role("button", name="Continue").click()
    heading(page, "Trading")
    passed("a wrong password and a wrong TOTP code show Kratos's messages as text")

    page.route("**/auth/self-service/logout/browser", lambda route: route.abort())
    page.get_by_role("button", name="Sign out").click()
    expect(status_line(page)).to_contain_text("sign-out failed: your session may still be active")
    expect(page.get_by_role("button", name="Try again")).to_be_visible()
    heading(page, "Trading")
    page.unroute("**/auth/self-service/logout/browser")
    page.reload()
    heading(page, "Trading")

    def lose(route):
        route.fetch()
        route.abort()

    page.evaluate("window.__holdSendKind('history')")
    until(page, "window.__sendHeld > 0")
    page.route(re.compile(r".*/auth/self-service/logout\?token=.*"), lose)
    page.get_by_role("button", name="Sign out").click()
    expect(status_line(page)).to_contain_text("sign-out failed: your session may still be active")
    with page.expect_response(HISTORY) as late:
        page.evaluate("window.__releaseSend()")
    if late.value.status != 401:
        fail(f"a read held across the lost sign-out was answered {late.value.status}, not 401: the session had not ended")
    until(page, "window.__sendConsumed > 0")
    page.evaluate("new Promise((done) => setTimeout(done, 0))")
    expect(status_line(page)).to_have_text("sign-out failed: your session may still be active")
    expect(page.get_by_role("button", name="Try again")).to_be_visible()
    heading(page, "Trading")
    expect(page.locator("#app")).to_have_attribute("aria-busy", "true")
    before = len(run.requests)
    cancel_all(page, settle=False)
    place(page, "buy", "100000.005", "0.0001", settle=False)
    page.evaluate("new Promise((done) => setTimeout(done, 0))")
    expect(status_line(page)).to_have_text("sign-out failed: your session may still be active")
    if any(r.url.startswith(BASE + "/v1/") and r.url != BASE + "/v1/page-error" for r in run.requests[before:]):
        fail("a trading control clicked after a failed sign-out sent a request")
    page.unroute(re.compile(r".*/auth/self-service/logout\?token=.*"))
    page.reload()
    heading(page, "Sign in")

    next_account(page)
    page.evaluate("window.__holdSendKind('logout')")
    page.get_by_role("button", name="Sign out").click()
    until(page, "window.__sendHeld > 0")
    page.get_by_role("button", name="Sign out").click()
    heading(page, "Sign in")
    expect(status_line(page)).to_have_text("signed out")
    with page.expect_response(re.compile(r".*/auth/self-service/logout/browser$")):
        page.evaluate("window.__releaseSend()")
    until(page, "window.__sendConsumed > 0")
    page.evaluate("new Promise((done) => setTimeout(done, 0))")
    expect(status_line(page)).to_have_text("signed out")
    heading(page, "Sign in")
    passed("a sign-out stopped before Kratos says it failed and the session stays; one whose answer was lost after Kratos ended the session says it failed, a read in flight that comes back 401 changes nothing, a trading control sends nothing, and a reload shows Sign in; an earlier sign-out answered after a later one succeeded changes nothing")
    ctx.close()
    return step


def fallback_verification(run):
    ctx, page = run.context()
    email = f"page-{secrets.token_hex(6)}@example.test"
    first = []

    def strip(route):
        answer = route.fetch()
        body = answer.json()
        body.pop("continue_with", None)
        first.extend(mail_codes(email, 1))
        route.fulfill(response=answer, json=body)

    page.route(re.compile(r".*/auth/self-service/registration\?flow=.*"), strip)
    sign_up(page, email, secrets.token_urlsafe(18))
    expect(page.get_by_role("button", name="Send a new code")).to_be_visible()
    codes = mail_codes(email, 2)
    codes.remove(first[0])
    verify(page, codes[0])
    passed("a registration answer without continue_with still verifies the address through a new verification flow")
    ctx.close()


def unverified_sign_in(run):
    ctx, page = run.context()
    email = f"page-{secrets.token_hex(6)}@example.test"
    password = secrets.token_urlsafe(18)
    sign_up(page, email, password)
    first = mail_codes(email, 1)[0]
    page.goto("/")
    sign_in(page, email, password)
    heading(page, "Verify your email")
    expect(status_line(page)).to_contain_text("verify your email first")
    codes = mail_codes(email, 2)
    codes.remove(first)
    verify(page, codes[0])
    passed("a sign-in before the email is verified goes to the code screen with Kratos's own verification flow, which sends the one new code, and that code verifies")
    ctx.close()


def text_only(run):
    ctx, page = run.context()

    def inject(route):
        answer = route.fetch()
        body = answer.json()
        body.setdefault("ui", {}).setdefault("messages", []).append({"id": 4000006, "type": "error", "text": SCRIPT})
        route.fulfill(response=answer, status=400, json=body)

    page.route(re.compile(r".*/auth/self-service/login\?flow=.*"), inject)
    page.goto("/")
    sign_in(page, "nobody@example.test", "not-a-password")
    expect(page.get_by_role("alert")).to_contain_text(SCRIPT)
    if page.evaluate("window.__pwned") is not None:
        fail("a Kratos message ran as HTML")
    passed("a Kratos message carrying markup is shown as text and runs nothing")
    ctx.close()


def history_markup(run, page):
    def inject(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        for e in body["entries"]:
            if e["kind"] == "order_accepted":
                e["body"]["tif"] = SCRIPT
        route.fulfill(response=answer, json=body)

    routed = routes.hold(page, HISTORY, inject)
    page.reload()
    heading(page, "Trading")
    expect(history_items(page, SCRIPT).first).to_be_visible()
    if page.evaluate("window.__pwned") is not None:
        fail("a history field ran as HTML")
    routes.release(page, HISTORY, routed)
    passed("an order history field carrying markup is shown as text and runs nothing")


CSV_HEADER = "generation,sequence,event,side,price_usdt,quantity_btc,amount,asset,fee_usdt,order,time,details"
CSV_PLANTED = '=HYPERLINK("http://x.test"),1'
CSV_CELLS = [
    ("plain", "plain"), ("a,b", '"a,b"'), ('say "hi"', '"say ""hi"""'), ("two\nlines", '"two\nlines"'),
    ("cr\rin", '"cr\rin"'), ("=1+2", "'=1+2"), ("+1x", "'+1x"), ("-x", "'-x"), ("@SUM(A1)", "'@SUM(A1)"),
    ("\tx", "'\tx"), ("\rx", "\"'\rx\""), ('=A1,"q"', '"\'=A1,""q"""'), ("-12.5", "-12.5"), ("-3", "-3"),
    ("0.004000", "0.004000"), ("100000.00", "100000.00"), ("", ""), (None, ""),
]
FILL_LINE = re.compile(r"Fill of order (\d+): (\d+\.\d{8}) BTC at (\d+\.\d{2}) USDT, fee (\d+\.\d{6}) USDT")


def csv_button(page):
    show(page, "History")
    return page.get_by_role("button", name="Download CSV", exact=True)


def csv_download(page, button):
    with page.expect_download() as d:
        button.focus()
        page.keyboard.press("Enter")
    download = d.value
    return download.suggested_filename, download.path().read_bytes().decode("utf-8")


def csv_rows(text):
    if not text.endswith("\r\n") or "\n" in text.replace("\r\n", ""):
        fail(f"the CSV's lines do not all end with CRLF: {text[:300]!r}")
    return list(csv.reader(io.StringIO(text, newline="")))


def history_download(run, page, opened):
    entries = history(page, opened)
    button = csv_button(page)
    count = f"{len(entries)} entr{'y' if len(entries) == 1 else 'ies'}"
    expect(page.locator("#history-count")).to_have_text(f"{count}, newest first")
    first, last = entries[0]["position"], entries[-1]["position"]
    expect(button).to_be_enabled()
    expect(button).to_have_accessible_description(f"{count} in the file, records {first['seq']} to {last['seq']}, oldest first")
    name, text = csv_download(page, button)
    if history(page, opened) != entries:
        fail("the account's history changed while the download check ran")
    want_name = f"fbx-activity-{first['gen']}-{first['seq']}-to-{last['gen']}-{last['seq']}.csv"
    if name != want_name:
        fail(f"the download is named {name!r}, not {want_name!r}")
    if not text.startswith(CSV_HEADER + "\r\n"):
        fail(f"the CSV's header row is {text.split(chr(13))[0]!r}, not {CSV_HEADER!r}")
    rows = csv_rows(text)[1:]
    if len(rows) != len(entries) or [r[1] for r in rows] != [str(e["position"]["seq"]) for e in entries]:
        fail(f"the CSV holds {len(rows)} rows, not one per History entry oldest first ({len(entries)})")
    fill = next(e for e in entries if e["kind"] == "fill")
    if int(fill["body"]["fee"]) <= 0:
        fail(f"the journey's fill carries no fee: {fill}")
    item = history_items(page, f"Fill of order {fill['body']['order']}:").first.inner_text().strip()
    shown = FILL_LINE.fullmatch(item)
    if not shown or shown.group(4) != usdt(fill["body"]["fee"]) or item != fill_text(fill["body"]):
        fail(f"the History list shows the fill as {item!r}")
    row = next(r for r in rows if r[1] == str(fill["position"]["seq"]))
    want = [fill["position"]["gen"], str(fill["position"]["seq"]), "fill", "", shown.group(3), shown.group(2), "", "",
            shown.group(4), shown.group(1), fill["time"], item]
    if row != want:
        fail(f"the fill's CSV row is {row}, not {want}")
    passed(f"pressing_download_csv_by_keyboard_saves_the_history_oldest_first_with_the_exact_header_one_row_per_entry_and_the_fills_amount_and_fee_as_the_list_shows_them: "
           f"{len(rows)} rows in {name}, fill row {row[4]} USDT x {row[5]} BTC, fee {row[8]} USDT")

    def plant(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        for e in body["entries"]:
            if e["kind"] == "order_accepted":
                e["body"]["side"] = CSV_PLANTED
        route.fulfill(response=answer, json=body)

    routed = routes.hold(page, HISTORY, plant)
    page.reload()
    heading(page, "Trading")
    expect(history_items(page, CSV_PLANTED).first).to_be_visible()
    _, text = csv_download(page, csv_button(page))
    routes.release(page, HISTORY, routed)
    accepted = [e for e in entries if e["kind"] == "order_accepted"]
    planted = [r for r in csv_rows(text)[1:] if r[2] == "order_accepted"]
    quoted = '"\'' + CSV_PLANTED.replace('"', '""') + '"'
    if not accepted or len(planted) != len(accepted) or any(r[3] != "'" + CSV_PLANTED for r in planted) or quoted not in text:
        fail(f"a planted side {CSV_PLANTED!r} was not quoted with its quotes doubled and an apostrophe before the '=': {planted}")
    passed(f"a_history_field_holding_a_comma_quotes_and_a_leading_equals_is_quoted_with_doubled_quotes_and_an_apostrophe_in_the_csv: {len(planted)} planted rows")

    bad = []
    for given, want in CSV_CELLS:
        got = page.evaluate("([g]) => window.fbxCsv.cell(g)", [given])
        if got != want:
            bad.append(f"{given!r} gave {got!r}, not {want!r}")
    if bad:
        fail(f"the page's CSV cells are not RFC 4180 with formulas neutralised: {bad}")
    passed(f"the_pages_csv_cell_quotes_commas_quotes_and_line_breaks_and_neutralises_formulas_but_keeps_negative_decimals_numbers: {len(CSV_CELLS)} fixed answers")

    gate = {"open": False, "held": []}

    def hold(route):
        if gate["open"]:
            route.continue_()
        else:
            gate["held"].append(route)

    held = gate["held"]
    page.route(HISTORY, hold)
    page.reload()
    heading(page, "Trading")
    button = csv_button(page)
    deadline = time.monotonic() + 30
    while not held:
        if time.monotonic() > deadline:
            fail("the page sent no history read to hold")
        page.wait_for_timeout(100)
    expect(button).to_be_disabled()
    expect(button).to_have_accessible_description("Nothing to export: the page has read no history entries yet.")
    gate["open"] = True
    for route in held:
        route.continue_()
    held.clear()
    expect(button).to_be_enabled()
    page.unroute(HISTORY)
    passed("with_no_history_entry_read_yet_download_csv_is_disabled_and_says_there_is_nothing_to_export_then_turns_on_when_the_entries_arrive")


CSV_LIST_SHOWN = 1000
CSV_URLS = """
() => {
  const real = URL.createObjectURL.bind(URL);
  window.__csvUrls = [];
  URL.createObjectURL = (blob) => {
    const url = real(blob);
    window.__csvUrls.push(url);
    return url;
  };
}
"""
CSV_PROBE = """
(url) => {
  const a = document.createElement("a");
  a.id = "csv-probe";
  a.href = url;
  a.download = "probe.csv";
  a.textContent = "probe";
  document.body.append(a);
}
"""


def csv_probe(page, url):
    page.evaluate(CSV_PROBE, url)
    try:
        with page.expect_download(timeout=10_000) as d:
            page.locator("#csv-probe").click()
        download = d.value
    except Exception:
        return None
    finally:
        page.evaluate("() => { const a = document.getElementById('csv-probe'); if (a) a.remove(); }")
    if download.failure() is not None:
        return None
    return download.path().read_bytes().decode("utf-8")


def history_download_overflow_and_sign_out(page, ctx, email, password, secret, step):
    seen = {}

    def overflow(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        real = body["entries"]
        if real and "real" not in seen:
            seen["real"] = real
            top = max(e["position"]["seq"] for e in real)
            body["entries"] = real + [{**real[i % len(real)], "position": {"gen": real[i % len(real)]["position"]["gen"], "seq": top + 1 + i}}
                                      for i in range(CSV_LIST_SHOWN + 1)]
            seen["top"] = top + CSV_LIST_SHOWN + 1
        route.fulfill(response=answer, json=body)

    routed = routes.hold(page, HISTORY, overflow)
    page.reload()
    heading(page, "Trading")
    button = csv_button(page)
    deadline = time.monotonic() + 30
    while "real" not in seen:
        if time.monotonic() > deadline:
            fail("the page sent no history read to widen")
        page.wait_for_timeout(100)
    n = len(seen["real"]) + CSV_LIST_SHOWN + 1
    expect(page.locator("#history-count")).to_have_text(f"{n} entries, newest first")
    expect(page.get_by_role("list", name="History").get_by_role("listitem")).to_have_count(CSV_LIST_SHOWN)
    expect(button).to_have_accessible_description(
        f"{n} entries in the file, records {seen['real'][0]['position']['seq']} to {seen['top']}, oldest first; "
        f"the History list shows the newest {CSV_LIST_SHOWN}")
    routes.release(page, HISTORY, routed)
    passed(f"when_the_page_holds_more_entries_than_the_history_list_shows_the_line_beside_download_csv_says_the_file_has_them_all_and_the_list_the_newest_{CSV_LIST_SHOWN}: {n} entries")

    other = ctx.new_page()
    other.goto("/")
    heading(other, "Trading")
    other.evaluate(CSV_URLS)
    expect(csv_button(other)).to_be_enabled()
    csv_download(other, csv_button(other))
    urls = other.evaluate("window.__csvUrls")
    if len(urls) != 1:
        fail(f"one Download CSV made {len(urls)} object URLs, not 1")
    live = csv_probe(other, urls[0])
    if live is None or not live.startswith(CSV_HEADER + "\r\n"):
        fail(f"the CSV object URL did not download its file before sign-out: {live!r:.200}")
    other.get_by_role("button", name="Sign out").click()
    heading(other, "Sign in")
    after = csv_probe(other, urls[0])
    if after is not None:
        fail(f"after sign-out the old CSV object URL still downloads the account's activity: {after[:200]!r}")
    other.close()
    passed("signing_out_revokes_the_csv_object_url_so_the_old_link_no_longer_downloads_the_accounts_activity")
    heading(page, "Sign in")
    sign_in(page, email, password)
    return second_factor(page, secret, step)


RECEIPT_UNREAD = "The page has not read all of your history yet, so this receipt may be missing records of this order."


def receipt(page, order):
    return page.get_by_role("dialog", name=f"Receipt for order {order}", exact=True)


def receipt_rows(dialog):
    return dialog.get_by_role("list", name="Order records", exact=True).get_by_role("listitem")


def receipt_lines(dialog):
    return [t.strip() for t in receipt_rows(dialog).locator(".main").all_inner_texts()]


def listed_for(page, order):
    show(page, "History")
    texts = page.get_by_role("list", name="History").get_by_role("listitem").all_inner_texts()
    return [t.strip() for t in reversed(texts) if re.search(rf"\b[Oo]rder {order}\b", t)]


def entry_button(page, pattern):
    return history_items(page, pattern).get_by_role("button")


def fills_of(entries, order):
    return [e for e in entries if e["kind"] == "fill" and e["body"]["order"] == order]


def fill_totals(fills):
    lots = sum(int(f["body"]["lots"]) for f in fills)
    value = sum(int(f["body"]["price"]) * int(f["body"]["lots"]) for f in fills)
    return lots, value, sum(int(f["body"]["fee"]) for f in fills)


def receipt_of_a_filled_order_by_keyboard(page, opened):
    entries = history(page, opened)
    order = next(e for e in entries if e["kind"] == "fill")["body"]["order"]
    accepted = next(e for e in entries if e["kind"] == "order_accepted" and e["position"]["seq"] == order)
    fills = fills_of(entries, order)
    listed = listed_for(page, order)
    opener = entry_button(page, f"Order accepted: order {order},")
    expect(opener).to_have_count(1)
    opener.focus()
    page.keyboard.press("Enter")
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_role("button", name="Close", exact=True)).to_be_focused()
    lines = receipt_lines(dialog)
    if lines != listed:
        fail(f"the receipt of order {order} lists {lines}, not the History lines of that order oldest first {listed}")
    shown = [t for t in lines if t.startswith(f"Fill of order {order}:")]
    if shown != [fill_text(f["body"]) for f in fills]:
        fail(f"the receipt's fill rows {shown} are not the fills the history holds {[fill_text(f['body']) for f in fills]}")
    expect(receipt_rows(dialog).first.locator(".sub")).to_contain_text(accepted["time"])
    lots, value, fee = fill_totals(fills)
    if fee <= 0 or value % lots:
        fail(f"the journey's filled order needs a fee and one price: {fills}")
    expect(dialog.get_by_label("Filled quantity", exact=True)).to_have_text(f"{size(lots)} BTC")
    expect(dialog.get_by_label("Total value", exact=True)).to_have_text(f"{usdt(value)} USDT")
    expect(dialog.get_by_label("Average price", exact=True)).to_have_text(f"{price(value // lots)} USDT")
    expect(dialog.get_by_label("Total fee", exact=True)).to_have_text(f"{usdt(fee)} USDT")
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text("Filled")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    expect(opener).to_be_focused()
    passed(f"a_filled_orders_receipt_opened_by_keyboard_lists_its_history_lines_and_fills_character_for_character_with_integer_totals_and_escape_returns_focus: "
           f"order {order}, {len(lines)} rows, {len(fills)} fill(s), {size(lots)} BTC, {usdt(value)} USDT, fee {usdt(fee)} USDT")


def market_my_fills(page):
    tab = page.context.new_page()
    try:
        tab.goto("/market/")
        fills = tab.request.get("/v1/fills?limit=1000").json()["fills"]
        if not fills:
            fail("Market needs the signed-in account's fill from the Trade journey")
        expect(tab.locator("#mk-status")).to_contain_text("Updated")
        tab.get_by_text("Candle data", exact=True).click()
        table = tab.get_by_role("table", name="Candle data")
        expect(table.get_by_role("cell", name=re.compile(r"\d+ \(\d+\.\d{4} BTC\)")).first).to_be_visible()
        chart = tab.get_by_role("region", name="Interactive price chart")
        chart.press("Shift+ArrowLeft")
        expect(tab.locator("#mk-crosshair")).to_contain_text("Close")
        chart.press("Equal")
        chart.press("ArrowRight")
        expect(chart.locator("canvas").first).to_be_visible()
    finally:
        tab.close()
    passed("Market renders the signed-in account's real fills in candle data and reads price and volume by keyboard")


def receipt_of_an_order_with_no_fills(page, opened):
    entries = history(page, opened)
    filled = {e["body"]["order"] for e in entries if e["kind"] == "fill"}
    cancels = {e["body"]["order"]: e for e in entries if e["kind"] == "order_cancelled"}
    order = next(e["position"]["seq"] for e in entries
                 if e["kind"] == "order_accepted" and e["position"]["seq"] in cancels and e["position"]["seq"] not in filled)
    listed = listed_for(page, order)
    opener = entry_button(page, re.compile(rf"^Order {order} cancelled$"))
    expect(opener).to_have_count(1)
    opener.click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    if receipt_lines(dialog) != listed:
        fail(f"the receipt of order {order} lists {receipt_lines(dialog)}, not {listed}")
    expect(dialog.get_by_label("Totals", exact=True)).to_have_count(0)
    expect(dialog.get_by_label("Filled quantity", exact=True)).to_have_count(0)
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text(f"Cancelled at {cancels[order]['time']}")
    dialog.get_by_role("button", name="Close", exact=True).click()
    expect(page.get_by_role("dialog")).to_have_count(0)
    expect(opener).to_be_focused()
    passed(f"an_order_with_no_fills_has_a_receipt_with_no_totals_row_that_says_it_was_cancelled: order {order}, {len(listed)} rows")


def receipt_of_a_partly_filled_then_cancelled_order(run, page, opened):
    status, v = signed(run.seller, "POST", "/v1/orders",
                       {"client_id": 8_801, "side": "sell", "price": 10_000_000, "lots": 1, "tif": "gtc"})
    if status != 200 or v.get("reply") != "accepted":
        fail(f"the second account's sell answered {status}: {v}")
    place(page, "buy", "100000.00", "0.0002")
    deadline = time.monotonic() + 30
    rest = []
    while not rest:
        if time.monotonic() > deadline:
            fail("the page's 0.0002 BTC buy did not rest at 0.0001 BTC after the second account's sell")
        rest = [o for o in page.request.get("/v1/orders/open").json()["orders"] if o["price"] == 10_000_000 and o["lots"] == 1]
        page.wait_for_timeout(100)
    order = rest[0]["id"]
    expect(history_items(page, f"Fill of order {order}:")).to_have_count(1)
    row = open_rows(page, "100000.00")
    opener = row.get_by_role("button", name=f"Receipt of order {order}", exact=True)
    opener.click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text("Still open: 0.00010000 BTC left at 100000.00 USDT")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    expect(opener).to_be_focused()
    write(page, row.get_by_role("button", name="Cancel"))
    expect(open_rows(page, "100000.00")).to_have_count(0)
    expect(history_items(page, re.compile(rf"^Order {order} cancelled$"))).to_have_count(1)
    entries = history(page, opened)
    fills = fills_of(entries, order)
    cancelled = next(e for e in entries if e["kind"] == "order_cancelled" and e["body"]["order"] == order)
    listed = listed_for(page, order)
    entry_button(page, re.compile(rf"^Order {order} cancelled$")).click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    lines = receipt_lines(dialog)
    want = [fill_text(f["body"]) for f in fills]
    if lines != listed or [t for t in lines if t.startswith("Fill of order")] != want or f"Order {order} cancelled" not in lines:
        fail(f"the receipt of the partly filled then cancelled order {order} lists {lines}, not {listed} with the fills {want} and the cancellation")
    lots, value, fee = fill_totals(fills)
    expect(dialog.get_by_label("Filled quantity", exact=True)).to_have_text(f"{size(lots)} BTC")
    expect(dialog.get_by_label("Total fee", exact=True)).to_have_text(f"{usdt(fee)} USDT")
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text(f"Cancelled at {cancelled['time']}, {size(lots)} of {size(2)} BTC filled")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    passed(f"a_partly_filled_then_cancelled_orders_receipt_shows_still_open_from_open_orders_then_its_fill_and_its_cancellation_from_history: "
           f"order {order}, {size(lots)} of {size(2)} BTC filled, {len(lines)} rows")


def receipt_at_phone_width(page, opened):
    order = next(e for e in history(page, opened) if e["kind"] == "fill")["body"]["order"]
    before = page.viewport_size
    page.set_viewport_size({"width": WIDTHS[0][0], "height": WIDTHS[0][1]})
    opener = entry_button(page, f"Order accepted: order {order},")
    opener.click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    found = []
    for width in (WIDTHS[0][0], *NARROW_PX):
        page.set_viewport_size({"width": width, "height": WIDTHS[0][1]})
        found += [f"at {width} px: {c}" for c in small_controls(page)]
        over, right, left = dialog.evaluate("(d) => [d.scrollWidth - d.clientWidth, d.getBoundingClientRect().right - innerWidth, d.getBoundingClientRect().left]")
        if over > 0 or right > 0 or left < 0 or sideways(page) > 0:
            found.append(f"at {width} px the receipt overflows: inner {over} px, right edge {right} px past the screen, left {left} px")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    page.set_viewport_size(before)
    if found:
        fail(f"the receipt at phone width: {found}")
    passed(f"the_receipt_and_the_history_entries_that_open_it_are_at_least_{TARGET_PX}px_targets_and_fit_the_screen_at_{WIDTHS[0][0]}_and_{NARROW_PX[-1]}px")


def receipt_without_an_exact_average_and_with_unread_history(page, opened):
    entries = history(page, opened)
    order = next(e for e in entries if e["kind"] == "fill")["body"]["order"]
    real = fills_of(entries, order)
    seen = {}

    def plant(route):
        if "next" in seen:
            route.fulfill(status=200, headers={"Cache-Control": "no-store"},
                          json={"entries": [], "next": seen["next"], "watermark": seen["watermark"], "generation": seen["generation"]})
            return
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        for e in body["entries"]:
            if "last" not in seen or e["position"]["seq"] > seen["last"]["seq"]:
                seen["last"] = e["position"]
        if body["next"] is not None or "last" not in seen:
            route.fulfill(response=answer, json=body)
            return
        last = seen["last"]
        planted = {**real[0], "position": {"gen": last["gen"], "seq": last["seq"] + 1},
                   "body": {**real[0]["body"], "lots": 2, "price": int(real[0]["body"]["price"]) + 1, "fee": 0}}
        seen["planted"] = planted
        seen["next"] = {"gen": last["gen"], "seq": last["seq"] + 2}
        seen["watermark"], seen["generation"] = body["watermark"], body["generation"]
        route.fulfill(response=answer, json={**body, "entries": body["entries"] + [planted], "next": seen["next"]})

    routed = routes.hold(page, HISTORY, plant)
    page.reload()
    heading(page, "Trading")
    deadline = time.monotonic() + 30
    while "planted" not in seen:
        if time.monotonic() > deadline:
            fail("the page sent no history read to plant a fill in")
        page.wait_for_timeout(100)
    expect(history_items(page, fill_text(seen["planted"]["body"]))).to_have_count(1)
    lots, value, _ = fill_totals(real + [seen["planted"]])
    if value % lots == 0:
        fail(f"the planted fill gives order {order} an exact average: {value} micro-USDT for {lots} lots")
    entry_button(page, f"Order accepted: order {order},").click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_label("Filled quantity", exact=True)).to_have_text(f"{size(lots)} BTC")
    expect(dialog.get_by_label("Total value", exact=True)).to_have_text(f"{usdt(value)} USDT")
    expect(dialog.get_by_label("Average price", exact=True)).to_have_text(
        f"not shown: {usdt(value)} USDT for {size(lots)} BTC is not a whole number of 0.01 USDT per BTC")
    expect(dialog.get_by_text(RECEIPT_UNREAD, exact=True)).to_be_visible()
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    routes.release(page, HISTORY, routed)
    page.reload()
    heading(page, "Trading")
    passed(f"a_receipt_whose_average_is_not_a_whole_tick_shows_the_total_value_and_quantity_instead_and_says_when_the_history_was_not_all_read: "
           f"{usdt(value)} USDT for {size(lots)} BTC")


REFUSED_TEXT = "Order rejected: buy 0.00010000 BTC at 94000.00 USDT: the price is too far from the reference"


def receipt_of_a_refused_order(page, opened):
    entries = history(page, opened)
    accepted = next(e for e in entries if e["kind"] == "order_accepted")
    seen = {}

    def plant(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        for e in body["entries"]:
            if "last" not in seen or e["position"]["seq"] > seen["last"]["seq"]:
                seen["last"] = e["position"]
        if body["next"] is not None or "last" not in seen or "planted" in seen:
            route.fulfill(response=answer, json=body)
            return
        last = seen["last"]
        seen["planted"] = {"position": {"gen": last["gen"], "seq": last["seq"] + 1}, "time": accepted["time"], "kind": "order_rejected",
                           "body": {"client_id": 77_001, "side": "buy", "price": 9_400_000, "lots": 1, "tif": "gtc", "reference": None, "reason": "collar"}}
        route.fulfill(response=answer, json={**body, "entries": body["entries"] + [seen["planted"]]})

    routed = routes.hold(page, HISTORY, plant)
    page.reload()
    heading(page, "Trading")
    opener = entry_button(page, REFUSED_TEXT)
    expect(opener).to_have_count(1)
    opener.click()
    dialog = page.get_by_role("dialog", name="Receipt for a refused order", exact=True)
    expect(dialog).to_be_visible()
    if receipt_lines(dialog) != [REFUSED_TEXT]:
        fail(f"the refused order's receipt lists {receipt_lines(dialog)}, not its one History line")
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text("Refused: the price is too far from the reference")
    expect(dialog.get_by_label("Totals", exact=True)).to_have_count(0)
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    expect(opener).to_be_focused()
    routes.release(page, HISTORY, routed)
    page.reload()
    heading(page, "Trading")
    passed("a_refused_orders_receipt_names_the_refusal_reason_and_has_no_totals: a planted order_rejected record, as no real place writes one (admission refuses first)")


def receipt_says_filled_when_open_orders_still_list_it(page, opened):
    entries = history(page, opened)
    fill = next(e for e in entries if e["kind"] == "fill")
    order = fill["body"]["order"]
    accepted = next(e for e in entries if e["kind"] == "order_accepted" and e["position"]["seq"] == order)

    def stale(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        body["orders"] = body["orders"] + [{"id": order, "side": accepted["body"]["side"], "price": accepted["body"]["price"], "lots": accepted["body"]["lots"],
                                            "tif": accepted["body"]["tif"], "batch": None, "seq": order, "fee_reserved": "0", "queued": []}]
        route.fulfill(response=answer, json=body)

    routed = routes.hold(page, "**/v1/orders/open", stale)
    show(page, "Trade")
    expect(page.get_by_role("list", name="Open orders").get_by_role("listitem").filter(has_text=f"order {order} ")).to_have_count(1)
    entry_button(page, f"Order accepted: order {order},").click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text("Filled")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    routes.release(page, "**/v1/orders/open", routed)
    show(page, "Trade")
    expect(page.get_by_role("list", name="Open orders").get_by_role("listitem").filter(has_text=f"order {order} ")).to_have_count(0)
    passed(f"a_filled_orders_receipt_says_filled_from_its_history_even_when_an_open_orders_read_taken_before_the_fill_still_lists_it: order {order}")


def open_id(page, ticks, lots):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        found = [o for o in page.request.get("/v1/orders/open").json()["orders"] if o["price"] == ticks and o["lots"] == lots]
        if found:
            return found[0]["id"]
        page.wait_for_timeout(100)
    fail(f"no open order of {lots} lots at {ticks} ticks within 30 s")


def modify(page, order, body):
    csrf = session(page)["csrf"]
    answer = page.request.patch(f"/v1/orders/{order}", data=json.dumps(body),
                                headers={"Content-Type": "application/json", "Origin": BASE, "X-CSRF-Token": csrf})
    if answer.status != 200 or answer.json().get("reply") not in ("modified", "replaced", "queued"):
        fail(f"PATCH /v1/orders/{order} {body} answered {answer.status}: {answer.text()}")


def receipt_of_a_lowered_then_filled_order(run, page, opened):
    place(page, "buy", "100000.00", "0.0002")
    order = open_id(page, 10_000_000, 2)
    modify(page, order, {"price": 10_000_000, "lots": 1, "expected": 2})
    lowered = re.compile(rf"^Order {order} lowered to 0\.00010000 BTC$")
    expect(history_items(page, lowered)).to_have_count(1)
    status, v = signed(run.seller, "POST", "/v1/orders",
                       {"client_id": 8_802, "side": "sell", "price": 10_000_000, "lots": 1, "tif": "gtc"})
    if status != 200 or v.get("reply") != "accepted":
        fail(f"the second account's sell answered {status}: {v}")
    expect(history_items(page, f"Fill of order {order}:")).to_have_count(1)
    fills = fills_of(history(page, opened), order)
    listed = listed_for(page, order)
    entry_button(page, lowered).click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    if receipt_lines(dialog) != listed:
        fail(f"the receipt of the lowered order {order} lists {receipt_lines(dialog)}, not {listed}")
    lots, value, fee = fill_totals(fills)
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text("Filled")
    expect(dialog.get_by_label("Filled quantity", exact=True)).to_have_text(f"{size(lots)} BTC")
    expect(dialog.get_by_label("Total value", exact=True)).to_have_text(f"{usdt(value)} USDT")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    passed(f"an_order_lowered_from_0_0002_to_0_0001_btc_then_filled_for_0_0001_btc_has_a_receipt_that_says_filled: order {order}, {len(listed)} rows")


def receipt_of_a_replaced_order(page, opened):
    place(page, "buy", "94500.00", "0.0001")
    order = open_id(page, 9_450_000, 1)
    modify(page, order, {"price": 9_440_000, "lots": 1, "expected": 1})
    replaced = re.compile(rf"^Order {order} replaced at 94400\.00 USDT, 0\.00010000 BTC$")
    expect(history_items(page, replaced)).to_have_count(1)
    record = next(e for e in history(page, opened) if e["kind"] == "order_replaced" and e["body"]["order"] == order)
    new = record["position"]["seq"]
    entry_button(page, replaced).click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text(f"Replaced by order {new} at {record['time']}")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    expect(history_items(page, re.compile(rf"^Fee reserve of order {new} released: "))).to_have_count(1)
    opening = [t for t in listed_for(page, order) if t.startswith(f"Order {order} replaced")] + listed_for(page, new)
    row = open_rows(page, "94400.00")
    row.get_by_role("button", name=f"Receipt of order {new}", exact=True).click()
    dialog = receipt(page, new)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text("Still open: 0.00010000 BTC left at 94400.00 USDT")
    if receipt_lines(dialog) != opening:
        fail(f"the new order {new}'s receipt lists {receipt_lines(dialog)}, not its History lines {opening}, starting with the replacement that opened it")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    write(page, row.get_by_role("button", name="Cancel"))
    expect(open_rows(page, "94400.00")).to_have_count(0)
    passed(f"a_replaced_orders_receipt_names_the_new_order_and_the_new_orders_receipt_opens_from_the_replacement: order {order} replaced by {new}")


def receipt_of_an_expired_order(page, opened):
    place(page, "buy", "94200.00", "0.0001", tif="IOC")
    deadline = time.monotonic() + 30
    found = []
    while not found:
        if time.monotonic() > deadline:
            fail("the IOC buy at 94200.00 did not expire within 30 s")
        entries = history(page, opened)
        ioc = [e["position"]["seq"] for e in entries if e["kind"] == "order_accepted" and e["body"]["price"] == 9_420_000]
        found = [e for e in entries if e["kind"] == "order_expired" and e["body"]["order"] in ioc]
        page.wait_for_timeout(100)
    order, when = found[0]["body"]["order"], found[0]["time"]
    entry_button(page, re.compile(rf"^Order {order} expired$")).click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text(f"Expired at {when}")
    expect(dialog.get_by_label("Totals", exact=True)).to_have_count(0)
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    passed(f"an_unfilled_next_batch_only_orders_receipt_says_expired: order {order}")


def receipt_of_an_order_cancelled_by_cancel_all(page, opened):
    place(page, "buy", "94300.00", "0.0001")
    order = open_id(page, 9_430_000, 1)
    cancel_all(page)
    expect(open_rows(page, "94300.00")).to_have_count(0)
    deadline = time.monotonic() + 30
    ends = []
    while not ends:
        if time.monotonic() > deadline:
            fail(f"no record of order {order}'s cancel within 30 s")
        ends = [e for e in history(page, opened) if (e["kind"] == "order_cancelled" and e["body"]["order"] == order)
                or (e["kind"] == "cancel_all" and order in e["body"].get("cancelled", []))]
        page.wait_for_timeout(100)
    end = ends[0]
    words = "Cancelled by Cancel all" if end["kind"] == "cancel_all" else "Cancelled"
    entry_button(page, f"Order accepted: order {order},").click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text(f"{words} at {end['time']}")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    passed(f"an_order_ended_by_cancel_all_has_a_receipt_that_says_when: order {order}, ended by its {end['kind']} record")


def receipt_follows_records_that_arrive_while_it_is_open(page, opened):
    place(page, "buy", "94600.00", "0.0001")
    order = open_id(page, 9_460_000, 1)
    opener = entry_button(page, f"Order accepted: order {order},")
    expect(opener).to_have_count(1)
    opener.focus()
    page.keyboard.press("Enter")
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text("Still open: 0.00010000 BTC left at 94600.00 USDT")
    close = dialog.get_by_role("button", name="Close", exact=True)
    expect(close).to_be_focused()
    answer = page.request.delete(f"/v1/orders/{order}", headers={"Origin": BASE, "X-CSRF-Token": session(page)["csrf"]})
    if answer.status != 200:
        fail(f"DELETE /v1/orders/{order} answered {answer.status}: {answer.text()}")
    cancelled = re.compile(rf"^Order {order} cancelled$")
    deadline = time.monotonic() + 30
    ends = []
    while not ends:
        if time.monotonic() > deadline:
            fail(f"no order_cancelled record of order {order} within 30 s")
        ends = [e for e in history(page, opened) if e["kind"] == "order_cancelled" and e["body"]["order"] == order]
        page.wait_for_timeout(100)
    expect(dialog.get_by_label("Outcome", exact=True)).to_have_text(f"Cancelled at {ends[0]['time']}")
    expect(receipt_rows(dialog).locator(".main").filter(has_text=cancelled)).to_have_count(1)
    expect(close).to_be_focused()
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    listed = listed_for(page, order)
    entry_button(page, f"Order accepted: order {order},").click()
    expect(receipt(page, order)).to_be_visible()
    if receipt_lines(receipt(page, order)) != listed:
        fail(f"order {order}'s receipt lists {receipt_lines(receipt(page, order))}, not {listed}")
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    passed(f"an_open_receipt_follows_the_history_as_it_loads_a_cancel_read_while_it_is_open_shows_with_focus_kept_on_close: order {order}")


LIST_SPY = """
() => {
  const real = document.createElement.bind(document);
  window.__lists = 0;
  window.__realCreate = real;
  document.createElement = (tag, ...rest) => {
    if (String(tag).toLowerCase() === "ul") window.__lists += 1;
    return real(tag, ...rest);
  };
}
"""


def receipt_is_not_rebuilt_while_nothing_changes(page, opened):
    place(page, "buy", "94700.00", "0.0001")
    order = open_id(page, 9_470_000, 1)
    expect(history_items(page, re.compile(rf"^Fee reserve of order {order} released: "))).to_have_count(1)
    entry_button(page, f"Order accepted: order {order},").click()
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    rows = receipt_rows(dialog)
    rows.first.evaluate("(li) => { li.__kept = true; }")
    page.evaluate(LIST_SPY)
    for _ in range(3):
        with page.expect_response(HISTORY):
            pass
        with page.expect_response(re.compile(r".*/v1/orders/open$")):
            pass
    built, kept = page.evaluate("() => [window.__lists, document.querySelector('#receipt li').__kept === true]")
    page.evaluate("() => { document.createElement = window.__realCreate; }")
    if built or not kept:
        fail(f"with nothing new for order {order} over three history and open-orders reads, the open receipt built {built} new record lists and its first row was {'kept' if kept else 'replaced'}")
    answer = page.request.delete(f"/v1/orders/{order}", headers={"Origin": BASE, "X-CSRF-Token": session(page)["csrf"]})
    if answer.status != 200:
        fail(f"DELETE /v1/orders/{order} answered {answer.status}: {answer.text()}")
    expect(rows.locator(".main").filter(has_text=re.compile(rf"^Order {order} cancelled$"))).to_have_count(1)
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    passed(f"an_open_receipt_builds_nothing_and_keeps_its_rows_while_no_record_changes_then_shows_a_new_record: order {order}, 3 quiet reads")


HISTORY_KINDS = ("All", "Orders", "Fills", "Deposits", "Withdrawals", "Other")
HISTORY_NO_MATCH = "No entries match this filter and search."
HISTORY_FILTER_NOTE = "The filter and search narrow this list only; Download CSV saves every entry the page has read."


def history_kind(kind):
    if kind == "fill":
        return "Fills"
    if kind.startswith(("order_", "request_")) or kind in ("cancel_all", "fee_released"):
        return "Orders"
    if kind.startswith("deposit_") or kind == "suspense_credited":
        return "Deposits"
    if kind.startswith(("withdrawal_", "attempt_")):
        return "Withdrawals"
    return "Other"


def history_controls(page):
    show(page, "History")
    return page.get_by_label("Show", exact=True), page.get_by_label("Search", exact=True)


def history_texts(page):
    return [t.strip() for t in page.get_by_role("list", name="History").get_by_role("listitem").all_inner_texts()]


def history_newest(entries):
    return sorted(entries, key=lambda e: e["position"]["seq"], reverse=True)


def history_matches(pairs, market, name, term):
    def found(e, text):
        traded = history_kind(e["kind"]) in ("Orders", "Fills")
        return term.lower() in (text + (" " + market if traded else "") + f" record {e['position']['seq']} {e['time']}").lower()
    return [t for e, t in pairs if (name == "All" or history_kind(e["kind"]) == name) and found(e, t)]


def history_narrowed(page, loaded, want):
    expect(page.locator("#history-shown")).to_have_text(f"{len(want)} of {loaded} entr{'y' if loaded == 1 else 'ies'} shown")
    got = history_texts(page)
    if got != want:
        fail(f"the History list shows {got}, not {want}")
    if want:
        expect(page.locator("#history-empty")).to_be_hidden()
    else:
        expect(page.locator("#history-empty")).to_be_visible()
        expect(page.locator("#history-empty")).to_have_text(HISTORY_NO_MATCH)


def history_filter_reset(page):
    kind, search = history_controls(page)
    kind.select_option(label="All")
    search.fill("")


def history_filter_and_search(page, opened):
    market = page.request.get("/v1/markets").json()["market"]
    entries = history_newest(history(page, opened))
    kind, search = history_controls(page)
    expect(kind).to_have_value("all")
    expect(search).to_have_value("")
    expect(page.locator("#history-shown")).to_have_text(f"{len(entries)} of {len(entries)} entries shown")
    expect(page.locator("#history-empty")).to_be_hidden()
    texts = history_texts(page)
    if len(texts) != len(entries):
        fail(f"the History list shows {len(texts)} entries, not the {len(entries)} the history holds")
    pairs = list(zip(entries, texts))
    options = [t.strip() for t in kind.locator("option").all_inner_texts()]
    if options != list(HISTORY_KINDS):
        fail(f"the History kind filter offers {options}, not {list(HISTORY_KINDS)}")
    sizes = {}
    for name in HISTORY_KINDS:
        kind.select_option(label=name)
        want = history_matches(pairs, market, name, "")
        history_narrowed(page, len(entries), want)
        sizes[name] = len(want)
    if not (sizes["Orders"] and sizes["Fills"] and sizes["Other"]) or sizes["Deposits"]:
        fail(f"the journey's history needs orders, fills and other records and no deposit to prove the filter: {sizes}")
    passed(f"the_history_kind_filter_shows_only_entries_of_that_kind_says_how_many_of_how_many_loaded_and_says_when_none_match: {sizes}")

    kind.select_option(label="All")
    order = next(e for e in entries if e["kind"] == "fill")["body"]["order"]
    search.focus()
    page.keyboard.press("Shift+Tab")
    expect(kind).to_be_focused()
    search.focus()
    page.keyboard.type(str(order))
    want = history_matches(pairs, market, "All", str(order))
    if not any(t.startswith(f"Fill of order {order}:") for t in want):
        fail(f"a search for order {order} would not find its fill: {want}")
    history_narrowed(page, len(entries), want)
    found = {}
    for term in (market.swapcase(), "uSdT", str(order)):
        search.fill(term)
        want = history_matches(pairs, market, "All", term)
        if not 0 < len(want) < len(pairs):
            fail(f"a search for {term!r} should narrow the history to some entries, not {len(want)} of {len(pairs)}")
        history_narrowed(page, len(entries), want)
        found[term] = len(want)
    search.fill("no such entry")
    history_narrowed(page, len(entries), [])
    passed(f"the_history_search_narrows_to_entries_whose_order_number_market_or_asset_holds_the_text_in_any_case_and_says_when_none_match: {found}")

    kind.select_option(label="Fills")
    search.fill(str(order))
    want = history_matches(pairs, market, "Fills", str(order))
    history_narrowed(page, len(entries), want)
    opener = entry_button(page, f"Fill of order {order}:")
    expect(opener).to_have_count(sum(t.startswith(f"Fill of order {order}:") for t in want))
    opener.first.focus()
    page.keyboard.press("Enter")
    dialog = receipt(page, order)
    expect(dialog).to_be_visible()
    page.keyboard.press("Escape")
    expect(page.get_by_role("dialog")).to_have_count(0)
    expect(opener.first).to_be_focused()
    passed(f"a_filtered_history_entry_still_opens_its_order_receipt_and_escape_returns_focus_to_it: order {order}, {len(want)} fill(s) shown")

    expect(page.get_by_text(HISTORY_FILTER_NOTE, exact=True)).to_be_visible()
    oldest = list(reversed(entries))
    first, last = oldest[0]["position"], oldest[-1]["position"]
    expect(csv_button(page)).to_have_accessible_description(f"{len(entries)} entr{'y' if len(entries) == 1 else 'ies'} in the file, records {first['seq']} to {last['seq']}, oldest first")
    name, text = csv_download(page, csv_button(page))
    rows = csv_rows(text)[1:]
    if [r[1] for r in rows] != [str(e["position"]["seq"]) for e in oldest]:
        fail(f"with the History list filtered to {len(want)} entries the CSV held records {[r[1] for r in rows]}, not every entry {[e['position']['seq'] for e in oldest]}")
    passed(f"download_csv_saves_every_history_entry_while_the_list_is_filtered_and_the_page_says_so: {len(rows)} rows in {name}, {len(want)} shown")

    history_filter_reset(page)
    place(page, "buy", "94800.00", "0.0001")
    placed = open_id(page, 9_480_000, 1)
    kind, search = history_controls(page)
    kind.select_option(label="Orders")
    search.fill(f"ORDER {placed}")
    listed = page.get_by_role("list", name="History").get_by_role("listitem")
    expect(listed.filter(has_text=f"Order accepted: order {placed},")).to_have_count(1)
    before = history(page, opened)
    answer = page.request.delete(f"/v1/orders/{placed}", headers={"Origin": BASE, "X-CSRF-Token": session(page)["csrf"]})
    if answer.status != 200:
        fail(f"DELETE /v1/orders/{placed} answered {answer.status}: {answer.text()}")
    deadline = time.monotonic() + 30
    after = before
    while not any(e["kind"] == "order_cancelled" and e["body"].get("order") == placed for e in after):
        if time.monotonic() > deadline:
            fail(f"no order_cancelled record of order {placed} within 30 s")
        page.wait_for_timeout(100)
        after = history(page, opened)
    expect(page.locator("#history-shown")).to_contain_text(f" of {len(after)} entries shown")
    expect(listed.filter(has_text=re.compile(rf"^Order {placed} cancelled$"))).to_have_count(1)
    texts = history_texts(page)
    if not any(re.fullmatch(rf"Order {placed} cancelled", t) for t in texts) or any(not re.search(rf"\b[Oo]rder {placed}\b", t) for t in texts):
        fail(f"after the history refreshed with order {placed}'s cancel, the list filtered to Orders and 'ORDER {placed}' shows {texts}")
    expect(kind).to_have_value("orders")
    expect(search).to_have_value(f"ORDER {placed}")
    passed(f"the_history_filter_and_search_stay_applied_when_new_records_arrive_and_the_list_redraws: order {placed}, {len(texts)} of {len(after)} shown")

    history_filter_reset(page)
    seen = {}

    def plant(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        real = body["entries"]
        if real and "real" not in seen:
            seen["real"] = real
            top = max(e["position"]["seq"] for e in real)
            gen, at = real[-1]["position"]["gen"], real[-1]["time"]
            body["entries"] = real + [
                {"kind": "deposit_credited", "position": {"gen": gen, "seq": top + 1}, "time": at, "body": {"asset": "BTC", "amount": "150000"}},
                {"kind": "withdrawal_requested", "position": {"gen": gen, "seq": top + 2}, "time": at, "body": {"asset": "USDT", "amount": "2500000"}},
            ]
        route.fulfill(response=answer, json=body)

    routed = routes.hold(page, HISTORY, plant)
    page.reload()
    heading(page, "Trading")
    kind, search = history_controls(page)
    deadline = time.monotonic() + 30
    while "real" not in seen:
        if time.monotonic() > deadline:
            fail("the page sent no history read to plant a deposit and a withdrawal in")
        page.wait_for_timeout(100)
    routes.release(page, HISTORY, routed)
    loaded = len(history(page, opened)) + 2
    expect(page.locator("#history-count")).to_have_text(f"{loaded} entries, newest first")
    for name, words, term, empty in (("Deposits", "Deposit credited: ", "btc", "usdt"), ("Withdrawals", "Withdrawal requested: ", "Usdt", "btc")):
        kind.select_option(label=name)
        search.fill("")
        texts = history_texts(page)
        if len(texts) != 1 or not texts[0].startswith(words):
            fail(f"the History list filtered to {name} shows {texts}, not the one planted {words!r} entry")
        search.fill(term)
        history_narrowed(page, loaded, texts)
        search.fill(empty)
        history_narrowed(page, loaded, [])
    passed("the_history_filter_finds_deposits_and_withdrawals_by_kind_and_by_asset")

    kind.select_option(label="Fills")
    before = page.viewport_size
    found = []
    for width in (WIDTHS[0][0], *NARROW_PX):
        page.set_viewport_size({"width": width, "height": WIDTHS[0][1]})
        found += [f"at {width} px: {c}" for c in small_controls(page)]
        for control in (kind, search):
            box = control.bounding_box()
            if box is None or box["x"] < 0 or box["x"] + box["width"] > width:
                found.append(f"at {width} px the {control.get_attribute('id')} control is outside the screen: {box}")
        over = sideways(page)
        if over > 0:
            found.append(f"at {width} px History scrolls sideways by {over} px")
    page.set_viewport_size(before)
    if found:
        fail(f"the History filter at phone width: {found}")
    history_filter_reset(page)
    page.reload()
    heading(page, "Trading")
    expect(page.locator("#history-count")).to_have_text(f"{len(history(page, opened))} entries, newest first")
    passed(f"the_history_filter_and_search_are_at_least_{TARGET_PX}px_targets_and_fit_the_screen_at_{WIDTHS[0][0]}_and_{NARROW_PX[-1]}px")


def history_filter_over_the_cap(page, opened):
    seen = {}

    def plant(route):
        answer = rewritable(route)
        if answer is None:
            return
        body = answer.json()
        real = body["entries"]
        if real and "real" not in seen:
            seen["real"] = real
            top = max(e["position"]["seq"] for e in real)
            gen, at = real[-1]["position"]["gen"], real[-1]["time"]
            seen["planted"] = [{"kind": "deposit_credited", "position": {"gen": gen, "seq": top + 1 + i}, "time": at,
                                "body": {"asset": "BTC", "amount": "100000000"}} for i in range(CSV_LIST_SHOWN + 1)]
            body["entries"] = real + seen["planted"]
        route.fulfill(response=answer, json=body)

    routed = routes.hold(page, HISTORY, plant)
    page.reload()
    heading(page, "Trading")
    kind, search = history_controls(page)
    deadline = time.monotonic() + 30
    while "real" not in seen:
        if time.monotonic() > deadline:
            fail("the page sent no history read to plant deposits in")
        page.wait_for_timeout(100)
    routes.release(page, HISTORY, routed)
    real = history_newest(history(page, opened))
    planted = seen["planted"]
    loaded = len(real) + len(planted)
    expect(page.locator("#history-count")).to_have_text(f"{loaded} entries, newest first")
    rows = page.get_by_role("list", name="History").get_by_role("listitem")
    hint = "narrow the search or use Download CSV"
    expect(page.locator("#history-shown")).to_have_text(f"{CSV_LIST_SHOWN} newest of {loaded} matching entries shown, of {loaded} loaded; {hint}")
    kind.select_option(label="Deposits")
    expect(page.locator("#history-shown")).to_have_text(f"{CSV_LIST_SHOWN} newest of {len(planted)} matching entries shown, of {loaded} loaded; {hint}")
    expect(rows).to_have_count(CSV_LIST_SHOWN)
    passed(f"when_more_entries_match_than_the_history_list_shows_the_line_says_how_many_match_and_to_narrow_the_search_or_use_download_csv: {len(planted)} planted deposits, {loaded} loaded")

    shown = rows.first.inner_text().strip()
    oldest = planted[0]
    term = f"record {oldest['position']['seq']}"
    want = [e for e in planted if term in f"{shown} record {e['position']['seq']} {e['time']}".lower()]
    if not 0 < len(want) < CSV_LIST_SHOWN:
        fail(f"a search for the oldest planted record {term} should find a few deposits, not {len(want)}")
    search.fill(term)
    expect(page.locator("#history-shown")).to_have_text(f"{len(want)} of {loaded} entries shown")
    expect(rows).to_have_count(len(want))
    first = real[-1]
    if first["kind"] != "account_opened":
        fail(f"the account's oldest record is {first['kind']}, not account_opened")
    kind.select_option(label="All")
    search.fill(f"Record {first['position']['seq']}")
    expect(rows.filter(has_text=re.compile(r"^Account opened$"))).to_have_count(1)
    passed(f"typing_an_entrys_record_number_finds_it_even_when_it_is_older_than_the_newest_{CSV_LIST_SHOWN}: record {term} gives {len(want)} deposit(s), record {first['position']['seq']} the account opening")
    history_filter_reset(page)
    page.reload()
    heading(page, "Trading")
    expect(page.locator("#history-count")).to_have_text(f"{len(history(page, opened))} entries, newest first")


def origins(run):
    bad = sorted({r.url for r in run.requests if not r.url.startswith(BASE + "/")})
    if bad:
        fail(f"the page made requests off its origin: {bad[:5]}")
    if any(r.url.startswith(BASE + "/x") for r in run.requests):
        fail("injected markup loaded an image")
    passed(f"every one of the {len(run.requests)} requests the browser made went to the page's origin")


def headers(run):
    ctx, page = run.context()
    for path in ("/", "/app.js", "/app.css"):
        answer = page.request.get(path)
        h = answer.headers
        got = (answer.status, h.get("content-security-policy"), h.get("x-content-type-options"), h.get("referrer-policy"),
               h.get("cache-control"))
        if got != (200, CSP, "nosniff", "no-referrer", "no-cache"):
            fail(f"{path} answered {got}")
    stale = []
    for method, url, status, control in run.answers:
        if not (url.startswith(BASE + "/v1/") or url.startswith(BASE + "/auth/")):
            continue
        if url.startswith(BASE + "/v1/") and (url.startswith(BASE + "/v1/markets") or status == 401):
            continue
        if control != "no-store":
            stale.append(f"{method} {url} {status} {control}")
    ctx.close()
    if stale:
        fail(f"signed-in answers without no-store: {stale[:5]}")
    passed("the page's files carry the CSP, nosniff, no-referrer and Cache-Control no-cache headers exactly; every /v1 answer to the session and every /auth/ answer is no-store")


def small_controls(page):
    return [f"{c['what']} {c['w']:.0f}x{c['h']:.0f}" for c in page.evaluate(CONTROLS)
            if min(c["w"], c["h"]) < (TARGET_MIN_PX if c["small"] else TARGET_PX)]


def sideways(page):
    return page.evaluate("document.documentElement.scrollWidth - window.innerWidth")


def sizes_and_reflow(page, where):
    found = []
    before = page.viewport_size
    for width, height in WIDTHS:
        page.set_viewport_size({"width": width, "height": height})
        found += [f"{where} at {width} px: {c}" for c in small_controls(page)]
    for width in NARROW_PX:
        page.set_viewport_size({"width": width, "height": WIDTHS[0][1]})
        over = sideways(page)
        if over > 0:
            found.append(f"{where} at {width} px scrolls sideways by {over} px")
    page.set_viewport_size(before)
    return found


def rgb(hexcolour):
    h = hexcolour.strip().lstrip("#")
    return "rgb(" + ", ".join(str(int(h[i:i + 2], 16)) for i in (0, 2, 4)) + ")"


def focus_rings(page, scheme):
    focus = page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--color-focus')")
    if not focus.strip():
        return [f"{scheme}: no --color-focus token"]
    want = ("solid", FOCUS_PX, rgb(focus), FOCUS_PX)
    found = []
    page.locator("body").click(position={"x": 1, "y": 1})
    for _ in range(4):
        page.keyboard.press("Tab")
        got = page.evaluate("""() => { const e = document.activeElement, c = getComputedStyle(e);
          return [`${e.tagName.toLowerCase()} ${(e.textContent || e.name || "").trim()}`, c.outlineStyle, c.outlineWidth, c.outlineColor, c.outlineOffset]; }""")
        if tuple(got[1:]) != want:
            found.append(f"{scheme}: {got[0]} shows outline {got[1:]}, not {list(want)}")
    return found


def focus_ring(run):
    problems = []
    for scheme in ("light", "dark"):
        ctx, page = run.context(color_scheme=scheme)
        page.goto("/")
        heading(page, "Sign in")
        problems += focus_rings(page, scheme)
        run.close(ctx)
    if problems:
        fail(f"V1 focus_ring_is_2px_focus_colour_with_2px_offset: {problems}")
    passed("V1 focus_ring_is_2px_focus_colour_with_2px_offset: Tab through Sign in in light and dark; each focused control shows a 2 px solid ring in the focus token's colour, 2 px off its edge")


def reduced_motion(run):
    ctx, page = run.context()
    page.goto("/")
    heading(page, "Sign in")
    motion = page.get_by_role("button", name="Sign in", exact=True).evaluate("(e) => getComputedStyle(e).transitionDuration")
    run.close(ctx)
    ctx, page = run.context(reduced_motion="reduce")
    page.goto("/")
    heading(page, "Sign in")
    moving = page.evaluate("""() => [...document.querySelectorAll("*")].map((e) => [e.tagName.toLowerCase(), getComputedStyle(e).transitionDuration])
      .filter(([, d]) => d.split(",").some((x) => x.trim() !== "0s"))""")
    run.close(ctx)
    if motion.split(",")[0].strip() != MOTION_FAST or moving:
        fail(f"V3 reduced_motion_sets_every_transition_to_0s: the Sign in button's transition is {motion!r}, not {MOTION_FAST}; under reduced motion these still move: {moving[:5]}")
    passed(f"V3 reduced_motion_sets_every_transition_to_0s: the Sign in button's transition is {MOTION_FAST} and, under reduced motion, every element's is 0s")


def signed_out_targets(run):
    problems = []
    ctx, page = run.context()
    page.goto("/")
    heading(page, "Sign in")
    problems += sizes_and_reflow(page, "Sign in")
    page.get_by_role("button", name="Create an account").click()
    heading(page, "Sign up")
    problems += sizes_and_reflow(page, "Sign up")
    run.close(ctx)
    return problems


VIEW_NAMES = ("Trade", "Funds", "History", "Account")


def design_trading(run, page, problems):
    settled(page)
    heading(page, "Trading")
    place(page, "buy", "95000.00", "0.0001")
    row = open_rows(page, "95000.00")
    expect(row).to_have_count(1)
    for view in VIEW_NAMES:
        show(page, view)
        problems += sizes_and_reflow(page, f"Trading, {view} view")
    before = page.viewport_size
    page.set_viewport_size({"width": WIDTHS[0][0], "height": WIDTHS[0][1]})
    show(page, "Orders")
    problems += [p for p in sizes_and_reflow(page, "Trading, Orders view") if " at 1280 px" not in p]
    show(page, "Trade")
    page.set_viewport_size(before)
    row = open_rows(page, "95000.00")
    write(page, row.get_by_role("button", name="Cancel"))
    expect(open_rows(page, "95000.00")).to_have_count(0)
    open_password_change(page)
    problems += sizes_and_reflow(page, "Change password")
    write(page, page.get_by_role("button", name="Back to trading"))
    heading(page, "Trading")
    if problems:
        fail(f"V2 targets_are_at_least_44px: {problems}")
    passed(f"V2 targets_are_at_least_44px: every visible button, field, select and link on Sign in, Sign up, each Trading view (Trade with an open order's Cancel, Funds, History, Account, and Orders on a phone) and Change password is at least {TARGET_PX} px each way at 360 and 1280 px, and no screen scrolls sideways at 360 or 320 px")


FRONT_TITLE = "FbatchEx: test-money BTC/USDT exchange for bots and AI agents"


def wordmark(page, where):
    found = []
    mark = page.get_by_role("img", name=PRODUCT, exact=True)
    if mark.count() != 1 or not mark.is_visible():
        found.append(f"{where}: {mark.count()} images named {PRODUCT}, or none visible")
    else:
        expect(mark).to_have_accessible_name(PRODUCT)
    if page.title() != FRONT_TITLE:
        found.append(f"{where}: the title is {page.title()!r}")
    if "FBX" in page.evaluate("document.body.innerText"):
        found.append(f"{where}: visible text says FBX")
    return found


def favicons(page):
    found = []
    links = page.evaluate("[...document.querySelectorAll('link[rel~=icon]')].map((l) => l.href)")
    if not links:
        found.append("the page links no icon")
    for href in links:
        if not href.startswith(BASE + "/"):
            found.append(f"icon {href} is not on the page's origin")
            continue
        answer = page.request.get(href)
        if answer.status != 200 or not answer.headers.get("content-type", "").startswith("image/svg+xml"):
            found.append(f"icon {href} answered {answer.status} {answer.headers.get('content-type')}")
            continue
        for n, seen in page.evaluate(ICON_DRAW, [href, list(ICON_PX)]):
            missing = [c for c in ICON_COLOURS if c not in seen]
            if missing:
                found.append(f"icon {href} drawn at {n} px lacks {missing}")
    return found


def logo_signed_out(run):
    marks, icons = [], []
    for scheme in ("light", "dark"):
        ctx, page = run.context(color_scheme=scheme)
        page.goto("/")
        heading(page, "Sign in")
        marks += wordmark(page, f"Sign in, {scheme}")
        if scheme == "light":
            icons = favicons(page)
        page.get_by_role("button", name="Create an account").click()
        heading(page, "Sign up")
        marks += wordmark(page, f"Sign up, {scheme}")
        run.close(ctx)
    return marks, icons


def logo_checks(page, signed_out):
    marks, icons = signed_out
    settled(page)
    heading(page, "Trading")
    marks += wordmark(page, "Trading")
    named = [m for m in marks if "images named" in m]
    texts = [m for m in marks if m not in named]
    if named:
        fail(f"L3 wordmark_accessible_name_is_FbatchEx: {named}")
    passed("L3 wordmark_accessible_name_is_FbatchEx: Sign in and Sign up in light and dark, and Trading, show one image named FbatchEx")
    if texts:
        fail(f"L4 page_shows_FbatchEx_never_FBX: {texts}")
    passed("L4 page_shows_FbatchEx_never_FBX: the title is FbatchEx: test-money BTC/USDT exchange for bots and AI agents and no visible text says FBX on Sign in, Sign up or Trading")
    if icons:
        fail(f"L5 favicon_is_served_same_origin: {icons}")
    passed(f"L5 favicon_is_served_same_origin: every icon link answers 200 as SVG from the page's origin and, drawn at {', '.join(map(str, ICON_PX))} px, shows the tile, stem and both bar colours")


def forced_colours(run):
    found = []
    for scheme in ("light", "dark"):
        ctx, page = run.context(color_scheme=scheme, forced_colors="active")
        page.goto("/")
        heading(page, "Sign in")
        text, _, fills, _ = page.evaluate(MARK_FILLS)
        if not fills or any(f != text for f in fills):
            found.append(f"forced colours, {scheme}: the wordmark fills {fills}, not CanvasText {text}")
        run.close(ctx)
    if found:
        fail(f"FC1 wordmark_uses_canvastext_in_forced_colors: {found}")
    passed("FC1 wordmark_uses_canvastext_in_forced_colors: with forced colours in light and dark, every part of the wordmark fills with the text's CanvasText")


def print_styles(run):
    ctx, page = run.context(color_scheme="dark")
    page.goto("/")
    heading(page, "Sign in")
    page.emulate_media(media="print")
    text, paper, fills, fields = page.evaluate(MARK_FILLS)
    run.close(ctx)
    wrong = [] if fills and set(fills) == {PRINT_INK} else [f"wordmark fills {fills}"]
    if text != PRINT_INK or paper != PRINT_PAPER:
        wrong.append(f"body {text} on {paper}")
    wrong += [f"field {c} on {b}" for c, b in fields if c != PRINT_INK or b != PRINT_PAPER]
    if wrong:
        fail(f"PR1 print_keeps_the_wordmark_and_text_dark: printing the dark scheme gives {wrong}")
    passed("PR1 print_keeps_the_wordmark_and_text_dark: printing the dark scheme draws the wordmark, the text and every field in black on white")


def logo_at_header_size(run):
    ctx, page = run.context()
    page.goto("/")
    heading(page, "Sign in")
    svg = page.request.get("/logo.svg").text()
    rects = [tuple(float(v) for v in m) for m in re.findall(r'<rect x="([0-9.]+)" y="([0-9.]+)" width="([0-9.]+)" height="([0-9.]+)"', svg)]
    paths = re.findall(r' d="([^"]+)"', svg)
    hole = re.findall(r"M[^M]*", paths[-1])[1:] if len(paths) >= 2 else []
    found = []
    if len(rects) < 3 or len(hole) != 1:
        found.append("logo.svg has no F of three parts or no cut-out in its last path")
    else:
        (sx, sy, sw, sh), (ux, uy, uw, uh) = rects[0], rects[1]
        corners = [float(v) for v in re.findall(r"-?[0-9.]+", hole[0])]
        cx, cy = sum(corners[0::2]) / 4, sum(corners[1::2]) / 4
        r = (max(corners[0::2]) - min(corners[0::2])) / 4
        boxes = [[sx + sw, uy, ux, uy + uh], [cx - r, cy - r, cx + r, cy + r], [sx + sw / 4, sh / 4, sx + 3 * sw / 4, 3 * sh / 4]]
        for cap in HEADER_CAPS_PX:
            w, h = (float(v) for v in re.search(r'viewBox="0 0 ([0-9.]+) ([0-9.]+)"', svg).groups())
            (gap_lo, _), (hole_lo, _), (_, stem_hi) = page.evaluate(LOGO_DRAW, [BASE + "/logo.svg", cap, boxes, w, h])
            if gap_lo >= 128 or hole_lo >= 128 or stem_hi != 255:
                found.append(f"at a {cap} px cap the gap's lightest alpha is {gap_lo}, the cut-out's {hole_lo}, the stem's fullest {stem_hi}")
    run.close(ctx)
    if found:
        fail(f"L7 logo_gap_and_diamond_show_at_header_size: {found}")
    passed(f"L7 logo_gap_and_diamond_show_at_header_size: logo.svg drawn at {' and '.join(map(str, HEADER_CAPS_PX))} px cap height shows the background in the F's gap and in the x's cut-out, and full ink in the stem")


class Contrast:
    def __init__(self):
        self.problems = []
        self.lowest = {}
        self.exempt = set()
        self.links = 0
        self.count = 0
        self.named = set()

    def measure(self, page, scheme, state, required=(), focus=False):
        got = page.evaluate(RENDERED, [list(required), focus])
        self.named.update(s for s in required if s not in got["missing"])
        self.problems += [f"{scheme} {state}: {p}" for p in got["problems"]]
        self.problems += [f"{scheme} {state}: nothing matching {s} was measured" for s in got["missing"]]
        self.exempt.update(f"{state}: {e}" for e in got["exempt"])
        self.links = max(self.links, page.locator("a[href]").count())
        for r in got["readings"]:
            self.count += 1
            if r["ratio"] < AA[r["kind"]]:
                self.problems.append(f"{scheme} {state}: {r['kind']} {r['what']} {r['fg']} on {r['bg']} is {r['ratio']:.2f}:1, under {AA[r['kind']]}")
            key = (scheme, state if r["kind"] in ("text", "large text") else "borders and focus")
            if key not in self.lowest or r["ratio"] < self.lowest[key][0]:
                self.lowest[key] = (r["ratio"], r["kind"], r["what"])

    def focus(self, page, scheme, state, presses):
        page.locator("body").click(position={"x": 1, "y": 1})
        for _ in range(presses):
            page.keyboard.press("Tab")
            self.measure(page, scheme, state, focus=True)

    def summary(self):
        out = []
        for scheme in ("light", "dark"):
            parts = [f"{state} {r:.2f} ({kind} {what})" for (s, state), (r, kind, what) in sorted(self.lowest.items()) if s == scheme]
            out.append(f"{scheme}: " + "; ".join(parts))
        return " | ".join(out)


def rendered_signed_out(run, c, scheme):
    ctx, page = run.context(color_scheme=scheme)
    page.goto("/")
    heading(page, "Sign in")
    c.measure(page, scheme, "Sign in", ("h2", "label", "input#email", "input#password", "button[type=submit]", "button:not([type=submit])"))
    c.focus(page, scheme, "Sign in focus", 4)
    sign_in(page, f"nobody-{secrets.token_hex(4)}@example.com", "not-the-password-1")
    expect(page.get_by_role("alert")).to_contain_text("credentials are invalid")
    c.measure(page, scheme, "sign-in alert", ("[role=alert] p",))
    page.get_by_role("button", name="Create an account").click()
    heading(page, "Sign up")
    c.measure(page, scheme, "Sign up", ("aside p", "label", "input", "button[type=submit]"))
    run.close(ctx)


def rendered_views(page, c, scheme):
    place(page, "buy", "95000.00", "0.0001")
    expect(open_rows(page, "95000.00")).to_have_count(1)
    show(page, "Trade")
    cancel = page.get_by_role("button", name="Cancel all")
    cancel.click()
    expect(page.get_by_role("button", name=re.compile(r"^Yes, cancel"))).to_be_visible()
    c.measure(page, scheme, "Trade view with Cancel all asking", (".pill-test", ".topnav a[aria-current]", ".topnav a:not([aria-current])", "#live span",
                                                                  ".strip dt", ".strip dd", ".market", ".ref-price", ".tag", ".what .sub",
                                                                  "#cancel-question", "#cancel-yes", "#cancel-keep", "#recent li", "summary"))
    page.get_by_role("button", name="Keep").click()
    show(page, "History")
    c.measure(page, scheme, "History view", ("h3", "#history-list li", "#history-count"))
    show(page, "Funds")
    c.measure(page, scheme, "Funds view", ("h3", ".balances dt", ".balances dd", "#funds-card p"))
    show(page, "Account")
    c.measure(page, scheme, "Account view", ("h3", "th, #keys-empty", "label", "select#scope", "input#ranges", "button[type=submit]", "button:not([type=submit])"))
    before = page.viewport_size
    page.set_viewport_size({"width": 390, "height": 844})
    show(page, "Trade")
    c.measure(page, scheme, "phone Trade view", (".tabs a", ".orders-line a", "#orders-summary", ".ref-price"))
    show(page, "Orders")
    c.measure(page, scheme, "phone Orders view", (".tabs a[aria-current]", ".tag", ".what .sub", "#cancel-all"))
    show(page, "Account")
    c.measure(page, scheme, "phone Account view", (".tabs a", "h3", "button"))
    page.set_viewport_size(before)
    cancel_all(page)
    expect(open_rows(page, "95000.00")).to_have_count(0)
    settled(page)


def rendered_trading(run, page, c, scheme):
    page.emulate_media(color_scheme=scheme)
    settled(page)
    heading(page, "Trading")
    rendered_views(page, c, scheme)
    show(page, "Trade")
    say_empty = page.get_by_role("status")
    choose_side(page, "buy")
    page.get_by_label("Price").fill("1.00")
    page.get_by_label("Size").fill("0.0001")
    expect(page.get_by_label("Order note", exact=True)).to_contain_text("No sell can match this price now")
    c.measure(page, scheme, "Trading with the price panel", ("h3", "label", "input#price", "fieldset.side label span", "fieldset.seg label span", "#p-reference", "#p-accepted",
                                                           "#p-spend", "#p-note", "#p-limit", "#fee-rule", "#amount", "#amount-label", "#use-ref",
                                                           ".quick button", "button[type=submit]", "button:not([type=submit])"))
    c.focus(page, scheme, "Trading focus", 8)
    place(page, "sell", "89999.99", "0.0001")
    expect(say_empty).to_contain_text("not sent yet: ")
    expect(page.get_by_role("button", name="Send anyway")).to_be_visible()
    c.measure(page, scheme, "pre-send warning", ("#status", "#actions button", "#order-outcome"))
    write(page, page.get_by_role("button", name="Send anyway"))
    expect(say_empty).to_contain_text("rejected: ")
    c.measure(page, scheme, "refusal", ("#status",))
    held = []
    markets = Switch(page, MARKETS)
    balance = Switch(page, "**/v1/balance")
    markets.act = held.append
    balance.act = held.append
    expect(page.get_by_label("Pre-check")).to_have_text(re.compile(r"^Pre-check not running for prices and your balance"))
    expect(page.get_by_label("Reference", exact=True)).to_contain_text("Out of date since")
    c.measure(page, scheme, "stale prices and balance", ("#p-check", "#p-reference", "#balance-freshness"))
    markets.off()
    balance.off()
    expect(page.get_by_label("Pre-check")).to_have_text("")
    balance.act = lambda route: route.fulfill(status=503, headers={"Retry-After": "1", "Cache-Control": "no-store"},
                                              json={"code": "resuming", "message": "catching up"})
    expect(page.locator("#connection")).to_have_text(re.compile(r"\S"))
    c.measure(page, scheme, "restarting (503 resuming)", ("#connection",))
    balance.off()
    expect(page.locator("#connection")).to_have_text("")
    restored = Switch(page, "**/v1/status")
    answer_restored = lambda route: route.fulfill(status=503, headers={"Retry-After": "1", "Cache-Control": "no-store"},
                                                  json={"code": "recovering", "state": "recovering", "message": "restored", "outcome": "not_applied"})
    balance.act = answer_restored
    restored.act = answer_restored
    expect(page.locator("#connection")).to_contain_text("the exchange is being restored; trading and transfers are closed for now")
    restored.off()
    balance.off()
    expect(page.locator("#connection")).to_have_text("")
    page.get_by_label("Price").fill("")
    page.get_by_label("Size").fill("")
    settled(page)
    open_password_change(page)
    c.measure(page, scheme, "Change password", ("h2", "label", "input#new-password", "input#new-password-again", "button[type=submit]",
                                                 "button:not([type=submit])"))
    c.focus(page, scheme, "Change password focus", 4)
    password_form(page, "one-new-password-1", "another-new-password-2")
    expect(page.get_by_role("alert")).to_have_text(PASSWORDS_DIFFER)
    c.measure(page, scheme, "Change password alert", ("[role=alert] p",))
    write(page, page.get_by_role("button", name="Back to trading"))
    heading(page, "Trading")
    settled(page)


def rendered_contrast(run, page):
    c = Contrast()
    for scheme in ("light", "dark"):
        rendered_signed_out(run, c, scheme)
        rendered_trading(run, page, c, scheme)
    page.emulate_media(color_scheme="no-override")
    if page.get_by_text(re.compile("test money", re.I)).count() and ".pill-test" not in c.named:
        c.problems.append("a test-money banner is on the page but no state of this check names it")
    if c.problems:
        fail(f"V4 page_text_meets_wcag_aa_as_rendered: {c.problems[:12]}")
    passed(f"V4 page_text_meets_wcag_aa_as_rendered: {c.count} computed-colour readings over the effective background, text 4.5:1, large text, "
           f"field and button borders and focus outlines 3:1; lowest per state, {c.summary()}; links on the page: {c.links}; "
           f"exempt as disabled: {sorted(c.exempt) or 'none shown on these screens'}")


def no_csp_violation(run):
    if run.csp:
        fail(f"C1 no_csp_violation_in_any_browser_context: {run.csp[:5]}")
    passed("C1 no_csp_violation_in_any_browser_context: every browser context watched securitypolicyviolation and none fired")


def amounts(page):
    table = [
        ("ticks", "100000.00", "10000000"), ("ticks", "100000.005", None), ("ticks", "0", None),
        ("ticks", "-1", None), ("ticks", "1e5", None), ("ticks", "0x10", None), ("ticks", "1.2.3", None),
        ("ticks", "90071992547409.92", None), ("lots", "0.0001", "1"), ("lots", "0.00015", None),
        ("lots", "1000.0001", None), ("usdt", "9899996000", "9899.996000"), ("btc", "10100000", "0.10100000"),
        ("btc", "18446744073709551615", "184467440737.09551615"),
    ]
    for fn, given, want in table:
        got = page.evaluate(f"([g]) => window.fbxAmounts.{fn}(g)", [given])
        if got != want:
            fail(f"fbxAmounts.{fn}({given!r}) gave {got!r}, not {want!r}")
    passed(f"the page's amount parsing and formatting give the {len(table)} fixed answers")


REFUSED = re.compile(r"\b[a-z]+(?:_[a-z]+)+\b")
UNKNOWN_CODE = "no_such_refusal_213"


def refusal_words(page):
    codes = json.loads(os.environ["FBX_REFUSAL_CODES"])
    if set(codes) != {"order", "funds"} or not all(codes.values()):
        fail(f"FBX_REFUSAL_CODES names no order and funds codes: {codes}")
    raw = []
    for form, names in codes.items():
        fallback = page.evaluate(f"([c]) => window.fbxRefusals.{form}(c)", [UNKNOWN_CODE])
        if not isinstance(fallback, str) or not fallback or UNKNOWN_CODE in fallback:
            raw.append(f"{form}: an unknown code gave {fallback!r}")
        for code in names:
            words = page.evaluate(f"([c]) => window.fbxRefusals.{form}(c)", [code])
            if not isinstance(words, str) or words == fallback or words == code or REFUSED.search(words) or len(words.split()) < 3:
                raw.append(f"{form}: {code} gave {words!r}")
    if raw:
        fail(f"refusal codes with no plain sentence of their own: {raw}")
    passed(f"every_reject_name_and_typed_refusal_reason_in_the_rust_source_has_a_plain_sentence_on_the_order_and_funds_forms: "
           f"{len(codes['order'])} order and {len(codes['funds'])} funds codes, and an unknown code shows a sentence, not the code")


def guest_journey(run):
    ctx, page = run.context()
    page.goto("/")
    page.get_by_role("button", name="Try it now").click()
    heading(page, "Trading")
    original = session(page)
    if not original["guest"]:
        fail("Try it now did not create a guest session")
    expect(page.get_by_text("For your first order", exact=False)).to_be_visible()
    expect(page.get_by_label("USDT available")).to_have_text("10000.000000")
    status, seller_order = signed(run.seller, "POST", "/v1/orders",
                                  {"client_id": 2, "side": "sell", "price": 10_000_000, "lots": 1, "tif": "gtc"})
    if status != 200 or seller_order.get("reply") != "accepted":
        fail(f"the guest's counterparty could not place an order ({status})")
    place(page, "buy", "100000.00", "0.0001")
    prompt = page.get_by_role("link", name="Keep this account and join the leaderboard")
    expect(prompt).to_be_visible()
    status, balance = page_read(page, "/v1/balance")
    if status != 200:
        fail(f"the guest balance answered {status}")
    funds = balance["usdt_available"]
    prompt.click()
    page.get_by_role("button", name="Add email").click()
    email = f"guest-{secrets.token_hex(6)}@example.test"
    password = secrets.token_urlsafe(18)
    page.get_by_label("Email").fill(email)
    page.get_by_label("Password").fill(password)
    page.get_by_role("button", name="Add email").click()
    heading(page, "Verify your email")
    verify(page, mail_codes(email, 1)[-1])
    sign_in(page, email, password)
    heading(page, "Second factor")
    page.get_by_role("button", name="Set up later").click()
    heading(page, "Trading")
    attached = session(page)
    if not attached["guest_email_attached"] or attached["account"] != original["account"]:
        fail("verified email did not attach to the existing guest")
    page.reload()
    heading(page, "Trading")
    show(page, "Account")
    page.get_by_role("button", name="Add authenticator").click()
    secret = page.get_by_label("Authenticator secret").inner_text().strip()
    step = step_after(0)
    page.get_by_label("Code").fill(totp(secret, step))
    page.get_by_role("button", name="Enrol").click()
    second_factor(page, secret, step)
    upgraded = session(page)
    if upgraded["guest"] or upgraded["account"] != original["account"]:
        fail("upgrading the guest changed or failed to upgrade its account")
    status, balance = page_read(page, "/v1/balance")
    if status != 200 or balance["usdt_available"] != funds:
        fail("upgrading the guest changed its balance")
    expect(history_items(page, "Fill of order")).to_have_count(1)
    ctx.close()
    passed("guest trades with one click, attaches email, and keeps its balance and fill after upgrading")


def guest_faucet_refused():
    with sync_playwright() as p:
        browser = p.chromium.launch()
        run = Run(browser, None)
        ctx, page = run.context()
        page.goto("/")
        with page.expect_response(lambda r: r.url == BASE + "/v1/guest/browser" and r.request.method == "POST") as refused:
            page.get_by_role("button", name="Try it now, no sign-up").click()
        answer = refused.value
        if answer.status != 429 or answer.json().get("code") != "faucet_rate":
            fail(f"the exhausted guest network answered {answer.status}, expected 429 faucet_rate")
        expect(page.locator("#status")).to_have_text("Guests from this network are used up for today.")
        expect(page.get_by_role("heading", name="Create an account", exact=True)).to_be_focused()
        email = page.get_by_label("Email", exact=True)
        expect(email).to_be_visible()
        expect(email).to_be_editable()
        expect(email).to_have_value("")
        expect(page.get_by_role("button", name="Sign up", exact=True)).to_be_enabled()
        ctx.close()
        browser.close()
    passed("the guest network refusal opens normal sign-up, with focus on Create an account and the email form ready")


def main():
    if os.environ.get("FBX_PAGE_ONLY") == "guest-refused":
        guest_faucet_refused()
        return
    with open("/run/page/seller.json", encoding="utf-8") as f:
        seller = json.load(f)
    ready()
    status, v = signed(seller, "POST", "/v1/faucet")
    if status != 200:
        fail(f"the second account's faucet claim answered {status}: {v}")
    if "operator" in seller:
        status, v = signed(seller["operator"], "POST", "/v1/faucet")
        if status != 200:
            fail(f"the operator bot's faucet claim answered {status}: {v}")
    with sync_playwright() as p:
        browser = p.chromium.launch(ignore_default_args=["--disable-back-forward-cache"])
        run = Run(browser, seller)
        if os.environ.get("FBX_PAGE_ONLY") == "password":
            password_change_stale(run, password_change(run))
            origins(run)
            browser.close()
            return
        if os.environ.get("FBX_PAGE_ONLY") == "walk":
            import layout_browser

            layout_browser.public_pages(run)
            ctx, page, *_ = main_flow(run)
            for price in ("95000.00", "94000.00"):
                place(page, "buy", price, "0.0001")
                expect(open_rows(page, price)).to_have_count(1)
            csrf(run, page)
            origins(run)
            no_csp_violation(run)
            ctx.close()
            guest_journey(run)
            browser.close()
            return
        if os.environ.get("FBX_PAGE_ONLY") == "keys":
            ctx, page, *_ = main_flow(run)
            keys_section(run, page)
            ended_session_keys(run, page)
            a_withdraw_key_is_shown_as_able_to_withdraw(run, page)
            ctx.close()
            browser.close()
            return
        import docs_browser
        import layout_browser
        if os.environ.get("FBX_PAGE_ONLY") == "docs":
            ctx, page, *_ = main_flow(run)
            docs_browser.checks(run, page)
            docs_browser.quickstart_runs(run)
            origins(run)
            no_csp_violation(run)
            browser.close()
            return
        if os.environ.get("FBX_PAGE_ONLY") == "layout":
            layout_browser.checks(run)
            origins(run)
            no_csp_violation(run)
            browser.close()
            return
        ctx, page, email, password, secret, step, opened = main_flow(run)
        if os.environ.get("FBX_PAGE_ONLY") == "leaderboard":
            leaderboard_journey(run, page)
            league_write_up_layout(run)
            origins(run)
            no_csp_violation(run)
            ctx.close()
            browser.close()
            return
        history_download(run, page, opened)
        receipt_of_a_filled_order_by_keyboard(page, opened)
        market_my_fills(page)
        receipt_of_an_order_with_no_fills(page, opened)
        receipt_of_a_partly_filled_then_cancelled_order(run, page, opened)
        receipt_at_phone_width(page, opened)
        receipt_without_an_exact_average_and_with_unread_history(page, opened)
        receipt_of_a_refused_order(page, opened)
        receipt_says_filled_when_open_orders_still_list_it(page, opened)
        receipt_of_a_lowered_then_filled_order(run, page, opened)
        receipt_of_a_replaced_order(page, opened)
        receipt_of_an_expired_order(page, opened)
        receipt_of_an_order_cancelled_by_cancel_all(page, opened)
        receipt_follows_records_that_arrive_while_it_is_open(page, opened)
        receipt_is_not_rebuilt_while_nothing_changes(page, opened)
        history_filter_and_search(page, opened)
        history_filter_over_the_cap(page, opened)
        step = history_download_overflow_and_sign_out(page, ctx, email, password, secret, step)
        held = password_change(run)
        refusals(run, page)
        lost_places(run, page, opened)
        price_hints(run, page)
        if os.environ.get("FBX_PAGE_STAGE") == "order":
            ctx.close()
            browser.close()
            return
        recovery_and_throttling(run, page, opened)
        csrf(run, page)
        cancel_refusal_keeps_status(page)
        cancel_queued_keeps_status(page)
        cancel_refused_by_rate_keeps_status(page)
        history_markup(run, page)
        amounts(page)
        refusal_words(page)
        keys_section(run, page)
        docs_browser.checks(run, page)
        ended_session_keys(run, page)
        a_withdraw_key_is_shown_as_able_to_withdraw(run, page)
        double_clicks(run, page)
        busy_while_writing(run, page)
        layout_browser.checks(run)
        focus_ring(run)
        reduced_motion(run)
        design_trading(run, page, signed_out_targets(run))
        rendered_contrast(run, page)
        logo_checks(page, logo_signed_out(run))
        forced_colours(run)
        print_styles(run)
        logo_at_header_size(run)
        stale_key(run, page)
        stale_refresh(run, page)
        stale_session(run, page)
        ctx.close()
        import outage_browser
        outage_browser.checks(browser)
        step = failures(run, email, password, secret, step)
        fallback_verification(run)
        unverified_sign_in(run)
        text_only(run)
        password_change_stale(run, held)
        docs_browser.quickstart_runs(run)
        origins(run)
        headers(run)
        no_csp_violation(run)
        browser.close()


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        fail(f"{type(e).__name__}: {e}")
