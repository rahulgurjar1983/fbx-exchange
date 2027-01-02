import html
import json
import os
import re
import subprocess
import sys
from decimal import Decimal
from pathlib import Path

from playwright.sync_api import expect

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b

SHOTS = Path("/shots")
SIZES = {"desktop": {"width": 1280, "height": 800}, "phone": {"width": 390, "height": 844}}
SERVED = (("/openapi.json", "application/json"), ("/llms.txt", "text/plain"), ("/docs/", "text/html"), ("/docs/quickstart/", "text/html"))
LINK = "API documentation"
PILOT = "https://pilot.fbatchex.com"
SAMPLE_ID = "0" * 31 + "1"
OVERFLOW = "() => document.documentElement.scrollWidth - document.documentElement.clientWidth"


def served(run):
    ctx, page = run.context()
    got = {}
    for path, kind in SERVED:
        answer = page.request.get(path)
        h = answer.headers
        seen = (answer.status, h.get("content-type", "").split(";")[0], h.get("content-security-policy"),
                h.get("x-content-type-options"), h.get("cache-control"))
        if seen != (200, kind, b.CSP, "nosniff", "no-cache"):
            b.fail(f"{path} answered {seen}, not 200 {kind} with the page's CSP, nosniff and no-cache")
        got[path] = answer.text()
    bare = page.request.get("/docs")
    if bare.status != 200 or not bare.url.endswith("/docs/"):
        b.fail(f"/docs answered {bare.status} at {bare.url}, not the docs page at /docs/")
    desc = json.loads(got["/openapi.json"])
    if desc.get("openapi") != "3.1.0":
        b.fail(f"/openapi.json says openapi {desc.get('openapi')!r}")
    if desc.get("servers") != [{"url": b.BASE}]:
        b.fail(f"/openapi.json lists {desc.get('servers')!r}, expected the public origin {b.BASE}")
    run.close(ctx)
    b.passed("openapi.json, llms.txt and the docs page are served by the front with the page's CSP, nosniff and no-cache, and /docs lands on /docs/")
    return desc


def described_routes_exist(run, desc):
    ctx, page = run.context()
    sent = 0
    for path, item in desc["paths"].items():
        for method in (m for m in item if m in ("get", "post", "put", "patch", "delete")):
            target = path.replace("{id}", SAMPLE_ID)
            answer = page.request.fetch(target, method=method.upper())
            sent += 1
            try:
                body = answer.json()
            except ValueError:
                body = None
            if answer.status == 405 or not isinstance(body, dict) or ("code" not in body and answer.status != 200):
                b.fail(f"{method.upper()} {target} answered {answer.status} {answer.text()[:80]!r}: the front's exchange does not serve this described route")
    run.close(ctx)
    b.passed(f"all {sent} operations openapi.json describes are served by the stack: none answers 405 or a bare 404 without a typed code")


def keys_of(desc, name):
    return desc["components"]["schemas"][name].get("required", [])


def live_shapes(run, desc):
    ctx, page = run.context()
    answer = page.request.get("/v1/markets")
    markets = answer.json()
    missing = [k for k in keys_of(desc, "Markets") if k not in markets]
    if answer.status != 200 or missing:
        b.fail(f"/v1/markets answered {answer.status} without the fields openapi.json requires: {missing}")
    refused = page.request.get("/v1/balance")
    body = refused.json()
    enum = desc["components"]["schemas"]["Error"]["properties"]["code"]["enum"]
    missing = [k for k in keys_of(desc, "Error") if k not in body]
    if refused.status != 401 or missing or body["code"] not in enum:
        b.fail(f"an unsigned /v1/balance answered {refused.status} {body}: not the Error shape openapi.json describes")
    run.close(ctx)
    reference = markets["reference"]
    if reference is None:
        b.fail("the stack has no reference price, so the worked example's order cannot be placed")
    ticks = int(round(float(reference["price"]) * 100)) - 100_000
    order = {"client_id": 9_100_001, "side": "buy", "price": ticks, "lots": 1, "tif": "gtc"}
    status, placed = b.signed(run.seller, "POST", "/v1/orders", order)
    missing = [k for k in keys_of(desc, "OrderReply") if k not in placed]
    if status != 200 or placed.get("reply") != "accepted" or missing:
        b.fail(f"the docs' limit buy answered {status} {placed}; the OrderReply fields missing: {missing}")
    status, open_orders = b.signed(run.seller, "GET", "/v1/orders/open")
    mine = [o for o in open_orders.get("orders", []) if o["id"] == placed["order"]]
    missing = [k for k in keys_of(desc, "OpenOrder") if mine and k not in mine[0]]
    if status != 200 or len(mine) != 1 or missing:
        b.fail(f"the placed order is not in /v1/orders/open as described: {status} {open_orders} {missing}")
    status, cancelled = b.signed(run.seller, "DELETE", f"/v1/orders/{placed['order']}")
    if status != 200 or cancelled.get("reply") != "cancelled":
        b.fail(f"the docs' cancel answered {status} {cancelled}")
    b.passed("the live answers carry the fields openapi.json requires: markets, a typed refusal, a placed limit buy, the open order and its cancel")


def quickstart_runs(run):
    ctx, page = run.context(viewport=SIZES["phone"])
    page.goto("/docs/")
    page.get_by_role("link", name="Python quickstart", exact=True).click()
    b.heading(page, "Python quickstart")
    over = page.evaluate(OVERFLOW)
    if over > 0:
        b.fail(f"the quickstart page scrolls sideways by {over} px on a phone")
    found = re.findall(r'<pre class="code" id="first-order" tabindex="0">(.*?)</pre>', page.request.get("/docs/quickstart/").text(), re.S)
    run.close(ctx)
    if len(found) != 1 or found[0].count(PILOT) != 1:
        b.fail(f"the quickstart page holds {len(found)} first-order scripts, or its script names the pilot's address not once")
    status, answer = b.signed(run.seller, "DELETE", "/v1/orders")
    if status != 200:
        b.fail(f"the second account's cancel all answered {status}: {answer}")
    status, guest = b.asked("POST", "/v1/guest")
    if status != 200:
        b.fail(f"the quickstart guest call answered {status}")
    status, market = b.asked("GET", "/v1/markets")
    if status != 200 or not market["accepted"]:
        b.fail(f"the quickstart could not read the accepted price band: {status}")
    tick = Decimal(market["tick"])
    ask = int(Decimal(market["reference"]["price"]) / tick)
    status, quote = b.signed(run.seller, "POST", "/v1/orders",
                             {"client_id": 9_100_002, "side": "sell", "price": ask, "lots": 1, "tif": "gtc"})
    if status != 200 or quote.get("reply") != "accepted":
        b.fail(f"the quickstart's counterparty sell answered {status}: {quote}")
    ran = subprocess.run([sys.executable, "-I", "-c", html.unescape(found[0]).replace(PILOT, b.BASE)], capture_output=True, text=True, timeout=120,
                         check=False, env={**os.environ, "FBX_KEY": guest["id"], "FBX_SECRET": guest["secret"]})
    said = dict(line.split(":", 1) for line in ran.stdout.splitlines() if ":" in line)
    if ran.returncode or set(said) != {"faucet", "order", "history", "fill", "resting", "cancel"}:
        b.fail(f"the quickstart's script exited {ran.returncode} and said {ran.stdout[-1500:]} {ran.stderr[-1000:]}")
    answers = {name: json.loads(value) for name, value in said.items()}
    order, resting = answers["order"], answers["resting"]
    fills = b.fills_of(answers["history"], order["order"])
    if (order["reply"] != "accepted" or resting["reply"] != "accepted" or order["order"] == resting["order"]
            or answers["cancel"].get("reply") != "cancelled"
            or len(fills) != 1 or fills[0]["body"] != answers["fill"] or answers["fill"]["lots"] != 1):
        b.fail(f"the quickstart did not fill one lot and cancel its later resting order: {answers}")
    at = market["watermark"]
    status, history = b.signed(guest, "GET", f"/v1/history?from_gen={at['gen']}&from_seq={at['seq']}")
    orders = [entry["body"] for entry in history.get("entries", []) if entry["kind"] == "order_accepted"]
    submitted = [(o["side"], o["lots"], o["tif"]) for o in orders]
    buy_max = int(Decimal(market["accepted"]["buy_max"]) / tick)
    if status != 200 or submitted != [("buy", 1, "ioc"), ("buy", 1, "gtc")] or orders[0]["price"] != buy_max:
        b.fail(f"the quickstart did not submit the documented IOC and resting buys: {orders}")
    b.passed("the quickstart's printed script fills a one-lot IOC at the accepted buy maximum, then places and cancels a resting buy")


def links(run, page):
    ctx, out = run.context()
    out.goto("/")
    b.heading(out, "Sign in")
    link = out.get_by_role("link", name=LINK)
    expect(link).to_be_visible()
    if link.get_attribute("href") != "/docs/":
        b.fail(f"the sign-in page's {LINK} link goes to {link.get_attribute('href')!r}, not /docs/")
    out.get_by_role("button", name="Create an account").click()
    b.heading(out, "Sign up")
    expect(out.get_by_role("link", name=LINK)).to_have_count(0)
    run.close(ctx)
    b.show(page, "Account")
    card = page.get_by_role("region", name="API keys")
    inside = card.get_by_role("link", name=LINK)
    expect(inside).to_be_visible()
    if inside.get_attribute("href") != "/docs/":
        b.fail(f"the Account view's {LINK} link goes to {inside.get_attribute('href')!r}, not /docs/")
    b.passed(f"the sign-in page and the Account view's API keys card each carry an '{LINK}' link to /docs/")


def rendered(run, desc):
    for name, size in SIZES.items():
        ctx, page = run.context(viewport=size)
        page.goto("/docs/")
        expect(page.get_by_role("heading", level=1)).to_be_visible()
        over = page.evaluate(OVERFLOW)
        if over > 0:
            b.fail(f"the docs page at {name} width scrolls sideways by {over} px")
        for path, item in desc["paths"].items():
            for method in (m for m in item if m in ("get", "post", "put", "patch", "delete")):
                if not page.get_by_text(f"{method.upper()} {path}", exact=True).count():
                    b.fail(f"the docs page shows no {method.upper()} {path}")
        tall = page.evaluate("() => [...document.querySelectorAll('pre')].filter((e) => e.scrollWidth > e.clientWidth && getComputedStyle(e).overflowX === 'visible').length")
        if tall:
            b.fail(f"{tall} code blocks on the docs page at {name} width spill out of their box")
        if SHOTS.is_dir():
            page.screenshot(path=str(SHOTS / f"docs-{name}.png"), full_page=True)
        run.close(ctx)
    b.passed("the docs page shows every described route, keeps inside the screen at desktop and phone width and has no outside request or CSP violation")


def checks(run, page):
    desc = served(run)
    described_routes_exist(run, desc)
    live_shapes(run, desc)
    quickstart_runs(run)
    links(run, page)
    rendered(run, desc)
