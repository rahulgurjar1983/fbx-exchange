import hashlib
import io
import json
import os
import re
import secrets
import sys
import time
import types
from pathlib import Path

import zxingcpp
from PIL import Image, ImageDraw
from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b
import custody_driver as cd
import waits

FUNDS = Path("/run/funds")
HOST = "exchange"
QR_SHA256 = "79ec86f82856005b1c887905cfccfcfbec3821ca61c7fd5a952faa5f778f791c"
DEPOSIT = "Deposit BTC on Bitcoin testnet4"
WARNING = ("Testnet coins only. Testnet coins have no value. Send only BTC on the Bitcoin testnet4 network to this address. "
           "Real bitcoin sent here is lost.")
BEING_MADE = "Your deposit address is being made."
NOT_READY = "Your deposit address is not ready yet. The deposit service may be stopped; tell the operator."
TIMING = "Credited after the network confirms it. The time varies; it can take an hour or more."
QR_NAME = "QR code of your deposit address"
FRESH_FAIL = re.compile(r"^Funds last updated \d\d:\d\d:\d\d UTC; retrying\.$")
NOT_CURRENT = "Funds are not current."
DEPOSITS_READ = re.compile(r".*/v1/deposits(\?.*)?$")
RAILS_READ = re.compile(r".*/v1/rails$")
ADDRESS_READ = re.compile(r".*/v1/deposit-address(\?.*)?$")
MARKETS_READ = re.compile(r".*/v1/markets$")
ADDRESS_WAIT_MS = 120_000
STALE_S = 30
OLDER = 10


def limits_line(day):
    return re.compile(r"^At least 0\.0001 BTC\. Your BTC limit is " + re.escape(day) + r" a day \(UTC\), over all BTC routes, as of "
                      r"\d\d:\d\d:\d\d UTC\. Cancelled withdrawals still count toward it\. The exchange's own daily limit can refuse "
                      r"sooner\. No exchange fee; the exchange pays the network fee\.$")


DEPOSIT_LIMITS = re.compile(r"^At least 0\.0001 BTC per deposit\. A deposit that would put your total credited today over "
                            r"the exchange's daily cap is held, not lost\. "
                            r"As of \d\d:\d\d:\d\d UTC\.$")
DEPOSIT_LIMITS_CAPPED = re.compile(r"^At least 0\.0001 BTC per deposit\. Your BTC deposit limit is 0\.0005 a day \(UTC\), "
                                   r"and 0\.0004 is left today\. A deposit that would put your total credited today over "
                                   r"the exchange's daily cap is held, not lost\. "
                                   r"As of \d\d:\d\d:\d\d UTC\.$")
OLDER_PAGES_LINE = "Older deposits are not checked here; see History."
NEXT_STEP = "Held by the exchange, not lost. An operator reviews held deposits."


CSP_WATCH = """
(() => {
  window.__csp = [];
  document.addEventListener("securitypolicyviolation", (e) => window.__csp.push(`${e.violatedDirective} ${e.blockedURI}`));
})();
"""


def trading(page):
    b.heading(page, "Trading")
    b.show(page, "Funds")


def funds(page):
    return page.get_by_role("region", name="Funds", exact=True)


def deposits(page):
    return page.get_by_role("list", name="Deposits").get_by_role("listitem")


def deposit(page, txid):
    return deposits(page).filter(has_text=f"Transaction {txid}")


def held_rows(page):
    return page.get_by_role("list", name="Held by the exchange").get_by_role("listitem")


def held_row(page, txid):
    return held_rows(page).filter(has_text=f"Transaction {txid}")


def check(t, name, fn):
    t.began = time.monotonic()
    try:
        fn(t)
    except SystemExit:
        t.failed.append(name)
        print(f"FAIL: {name}", flush=True)
        explain(t)
        isolate(t)
        return
    except Exception as e:
        t.failed.append(name)
        print(f"FAIL: {name}: {type(e).__name__}: {str(e)[:1500]}", flush=True)
        explain(t)
        isolate(t)
        return
    b.passed(name)


def isolate(t):
    try:
        for page in t.ctx.pages[1:]:
            page.close()
        page = t.page
        page.evaluate("window.__hold = null; window.__holdSend = null; window.__release(); window.__releaseSend()")
        page.unroute_all()
        page.reload()
        trading(page)
        expect(withdraw(page).get_by_role("button", name="Review", exact=True).or_(check_button(page))
               .or_(withdraw(page).get_by_role("button", name="Done", exact=True))).to_be_visible()
        if check_button(page).count():
            pace(t, 1)
            taken(t, page, check_button(page))
            expect(check_button(page)).to_have_count(0, timeout=90_000)
        print("WAITED: the failed check's tabs, holds and routes were cleared; its stored intent was resolved by Check", flush=True)
    except BaseException as e:
        print(f"WAITED: clearing after the failed check did not finish: {type(e).__name__}: {str(e)[:300]}", flush=True)


def explain(t):
    for n, ctx in enumerate(t.browser.contexts):
        for page in ctx.pages:
            try:
                shown = page.locator("#withdraw").inner_text(timeout=2000) if page.locator("#withdraw").count() else page.locator("#app").inner_text(timeout=2000)[:300]
                kept = page.evaluate("JSON.stringify(Object.entries(localStorage).filter(([k]) => k.startsWith('fbx-withdrawal-')))")
            except Exception as e:
                shown, kept = f"unreadable: {e}", ""
            print(f"WAITED: context {n} page {page.url} shows {shown!r}; stored {kept}", flush=True)
    answers = [a[:3] for a in t.run.answers if "/v1/withdrawals" in a[1] and a[0] != "GET"][-8:]
    print(f"WAITED: the last withdrawal writes answered {answers}", flush=True)
    busiest(t)


def driven(t, what, path, fields):
    status, answer = t.driver.fenced(path, fields)
    if status != 200:
        b.fail(f"the custody driver's {what} answered {status}: {answer}")


def reads(t, pattern):
    return len([r for r in t.run.requests if r.method == "GET" and pattern.match(r.url)])


def mark(page):
    page.evaluate("window.__marker = 'funds'")


def same_page(page, what):
    if page.evaluate("window.__marker") != "funds":
        b.fail(f"{what} came with a navigation or a reload")


def deposit_block(t):
    page = t.page
    region = funds(page)
    expect(region.get_by_role("heading", name=DEPOSIT, exact=True)).to_be_visible()
    expect(region.get_by_text(WARNING, exact=True)).to_be_visible()
    expect(region.get_by_text(BEING_MADE, exact=True)).to_be_visible()
    if region.get_by_text(WARNING, exact=True).bounding_box()["y"] >= region.get_by_text(BEING_MADE, exact=True).bounding_box()["y"]:
        b.fail("the testnet warning is not shown before the deposit address")


def vendored_qr(t):
    answer = t.page.request.get("/vendor/qrcode.js")
    got = (answer.status, hashlib.sha256(answer.body()).hexdigest(), answer.headers.get("content-security-policy"))
    if got != (200, QR_SHA256, b.CSP):
        b.fail(f"/vendor/qrcode.js answered {got}, not 200 with sha256 {QR_SHA256} under the page's CSP")
    if not any(r.url == f"{b.BASE}/vendor/qrcode.js?v={QR_SHA256}" for r in t.run.requests):
        b.fail(f"the page did not load /vendor/qrcode.js?v={QR_SHA256}")


def faucet_absent(t):
    page = t.page
    answer = page.request.get("/v1/markets")
    if answer.status != 200 or answer.json().get("faucet") is not False:
        b.fail(f"/v1/markets answered {answer.status} with faucet "
               f"{None if answer.status != 200 else answer.json().get('faucet')!r}: no house pays this journal's faucet")
    expect(page.get_by_role("button", name="Claim faucet")).to_have_count(0)


def other_rails(t):
    page = t.page
    region = funds(page)
    for line in ("BTC on bitcoin-regtest is not supported on this page.", "USDT on ethereum-sepolia is not supported on this page."):
        expect(region.get_by_text(line, exact=True)).to_be_visible()
    asked = [r.url for r in t.run.requests if "/v1/deposit-address" in r.url]
    if not asked or any(u != b.BASE + "/v1/deposit-address?asset=BTC&network=bitcoin-testnet4" for u in asked):
        b.fail(f"the page asked for these deposit addresses: {sorted(set(asked))}")


def pending_address(t):
    ctx = t.browser.new_context(base_url=b.BASE, storage_state=t.ctx.storage_state())
    seen = b.Run(t.browser, None)
    b.WATCHED[:] = [t.run]
    steps = []
    try:
        ctx.on("request", seen.sent)
        ctx.on("response", seen.answered)
        ctx.on("requestfinished", seen.finished)
        ctx.on("requestfailed", seen.failed)
        page = ctx.new_page()
        page.set_default_timeout(b.WAIT_MS)
        asked = []
        page.on("request", lambda r: asked.append("address" if "/v1/deposit-address" in r.url else "deposits")
                if "/v1/deposit-address" in r.url or DEPOSITS_READ.match(r.url) else None)
        page.clock.install()
        steps.append(("page opened", time.monotonic(), None))
        page.goto("/")
        trading(page)
        region = funds(page)
        expect(region.get_by_text(BEING_MADE, exact=True)).to_be_visible()
        start = page.evaluate("Date.now()")
        steps.append(("being made shown", time.monotonic(), start))
        if region.get_by_text(NOT_READY, exact=True).count():
            b.fail("the address is called not ready before 2 minutes")
        page.clock.set_system_time((start + ADDRESS_WAIT_MS - 10_000) / 1000)
        rendered_after(page, asked, len(asked))
        steps.append(("a pending address was read and shown after the clock moved 110 s", time.monotonic(), page.evaluate("Date.now()")))
        if not ADDRESS_WAIT_MS - 10_000 <= page.evaluate("Date.now()") - start < ADDRESS_WAIT_MS:
            b.fail(f"the page's clock reads {page.evaluate('Date.now()')}, not between 110 s and 120 s after {start}")
        if region.get_by_text(NOT_READY, exact=True).count():
            b.fail("the address is called not ready before 2 minutes passed on the page's clock")
        page.clock.set_system_time((start + ADDRESS_WAIT_MS + 5_000) / 1000)
        steps.append(("moved the clock to 125 s", time.monotonic(), page.evaluate("Date.now()")))
        if not 0 <= page.evaluate("Date.now()") - start - ADDRESS_WAIT_MS - 5_000 < ADDRESS_WAIT_MS:
            b.fail(f"the page's clock reads {page.evaluate('Date.now()')}, not 125 s after {start}")
        expect(region.get_by_text(NOT_READY, exact=True)).to_be_visible()
        expect(region.get_by_text(BEING_MADE, exact=True)).to_be_visible()
        before = asked.count("address")
        deadline = time.monotonic() + 20
        while asked.count("address") < before + 2:
            if time.monotonic() > deadline:
                b.fail(f"the page stopped reading a pending address: {asked.count('address') - before} reads in 20 s after it said not ready")
            page.wait_for_timeout(200)
    except BaseException:
        pending_explain(ctx, seen, steps)
        raise
    finally:
        ctx.close()


def rendered_after(page, asked, mark):
    deadline = time.monotonic() + b.WAIT_MS / 1000
    while True:
        later = asked[mark:]
        if "address" in later and "deposits" in later[later.index("address"):]:
            return
        if time.monotonic() > deadline:
            b.fail(f"no pending address read was shown within {b.WAIT_MS} ms after the page's clock moved: {later}")
        page.wait_for_timeout(200)


def pending_explain(ctx, seen, steps):
    now = time.monotonic()
    start = steps[0][1] if steps else now
    for what, at, clock in steps:
        print(f"WAITED: {what} at {at - start:.1f} s real, page clock {clock}", flush=True)
    for page in ctx.pages:
        try:
            print(f"WAITED: Funds shows {funds(page).inner_text(timeout=2000)!r} at page clock {page.evaluate('Date.now()')}", flush=True)
        except Exception as e:
            print(f"WAITED: Funds unreadable: {type(e).__name__}: {str(e)[:300]}", flush=True)
    for r in sorted(seen.timeline.values(), key=lambda r: r["at"]):
        if r["path"].startswith("/v1/"):
            print(f"WAITED: at {r['at'] - start:.1f} s real: {waits.line(r, now)}", flush=True)


def qr_matches(t):
    page = t.page
    driven(t, "address bind", "/internal/v1/address", {"account": t.account, "rail": cd.RAIL, "address": cd.BOUND})
    region = funds(page)
    shown = region.get_by_label("Your deposit address", exact=True)
    expect(shown).to_have_text(cd.BOUND)
    expect(region.get_by_text(TIMING, exact=True)).to_be_visible()
    text = shown.inner_text()
    page.get_by_role("button", name="Copy address").click()
    expect(page.get_by_role("button", name="Copied")).to_be_visible()
    copied = page.evaluate("navigator.clipboard.readText()")
    image = region.get_by_role("img", name=QR_NAME)
    shape = image.evaluate("""(svg) => [svg.namespaceURI, [...svg.querySelectorAll('*')].every((n) => n.tagName === 'rect'
      && ['x', 'y', 'width', 'height'].every((a) => /^\\d+$/.test(n.getAttribute(a) || ''))
      && /^#[0-9a-f]{6}$/.test(n.getAttribute('fill') || '') && !n.hasAttribute('style')), svg.hasAttribute('style')]""")
    if shape != ["http://www.w3.org/2000/svg", True, False]:
        b.fail(f"the QR code is not an SVG of numeric rect elements with fixed fills and no style: {shape}")
    found = zxingcpp.read_barcodes(Image.open(io.BytesIO(image.screenshot())))
    decoded = [(r.format == zxingcpp.BarcodeFormat.QRCode, r.bytes) for r in found]
    want = cd.BOUND.encode()
    if decoded != [(True, want)] or text.encode() != want or copied.encode() != want:
        b.fail(f"decoded {decoded}, shown {text!r}, copied {copied!r}; all must be {cd.BOUND!r}")
    violations = page.evaluate("window.__csp")
    reported = [m for m in t.run.console if "Content Security Policy" in m]
    if violations or reported:
        b.fail(f"CSP violations: {violations} {reported}")


def confirmations_change(t):
    page = t.page
    mark(page)
    deposit_one = cd.identity(40000, "a1")
    driven(t, "pending report", "/internal/v1/pending", {"rail": cd.RAIL, "deposits": [{"identity": deposit_one, "confirmations": 2}], "attempts": []})
    expect(deposit(page, "a1" * 32)).to_contain_text("Pending: 0.0004 BTC, 2 confirmations. Not spendable yet.")
    expect(page.get_by_label("BTC available")).to_have_text("0.00000000")
    driven(t, "pending report", "/internal/v1/pending", {"rail": cd.RAIL, "deposits": [{"identity": deposit_one, "confirmations": 3}], "attempts": []})
    start = reads(t, DEPOSITS_READ)
    expect(deposit(page, "a1" * 32)).to_contain_text("Pending: 0.0004 BTC, 3 confirmations. Not spendable yet.")
    took = reads(t, DEPOSITS_READ) - start
    if took > 2:
        b.fail(f"the new confirmation count showed after {took} deposit reads, not within two")


def pending_then_credited(t):
    page = t.page
    driven(t, "credit", "/internal/v1/credit", {"rail": cd.RAIL, "identity": cd.identity(40000, "a1"), "block": cd.block("0c", 100)})
    driven(t, "pending report", "/internal/v1/pending", {"rail": cd.RAIL, "deposits": [], "attempts": []})
    row = deposit(page, "a1" * 32)
    expect(row).to_have_count(1)
    expect(row).to_contain_text("Credited: 0.0004 BTC, in block 100.")
    expect(page.get_by_label("BTC available")).to_have_text("0.00040000")
    same_page(page, "the credit")


def removed_then_reincluded(t):
    page = t.page
    mark(page)
    three = cd.identity(10000, "a3")
    driven(t, "credit", "/internal/v1/credit", {"rail": cd.RAIL, "identity": three, "block": cd.block("0e", 102)})
    expect(deposit(page, "a3" * 32)).to_contain_text("Credited: 0.0001 BTC, in block 102.")
    expect(page.get_by_label("BTC available")).to_have_text("0.00050000")
    driven(t, "removal", "/internal/v1/removed", {"identity": three, "occurrence": 1})
    row = deposit(page, "a3" * 32)
    expect(row).to_have_count(1)
    expect(row).to_contain_text("Removed: 0.0001 BTC. The block was replaced; it may come back as pending.")
    expect(page.get_by_label("BTC available")).to_have_text("0.00040000")
    driven(t, "pending report", "/internal/v1/pending", {"rail": cd.RAIL, "deposits": [{"identity": three, "confirmations": 1}], "attempts": []})
    expect(row).to_have_count(2)
    expect(deposits(page).first).to_contain_text("Pending: 0.0001 BTC, 1 confirmation. Not spendable yet.")
    expect(deposits(page).first).to_contain_text("a3" * 32)
    expect(row.filter(has_text="Removed: 0.0001 BTC.")).to_have_count(1)
    driven(t, "pending report", "/internal/v1/pending", {"rail": cd.RAIL, "deposits": [], "attempts": []})
    expect(row).to_have_count(1)
    same_page(page, "the removal and the re-inclusion")


def suspense(t):
    page = t.page
    driven(t, "credit", "/internal/v1/credit", {"rail": cd.RAIL, "identity": cd.identity(5000, "a2"), "block": cd.block("0d", 101)})
    expect(deposit(page, "a2" * 32)).to_contain_text("Needs operator review: 0.00005 BTC, not credited (below the minimum).")
    balances = len([a for a in t.run.answers if a[1] == b.BASE + "/v1/balance" and a[2] == 200])
    deadline = time.monotonic() + 30
    while len([a for a in t.run.answers if a[1] == b.BASE + "/v1/balance" and a[2] == 200]) < balances + 2:
        if time.monotonic() > deadline:
            b.fail("the page stopped reading balances")
        page.wait_for_timeout(100)
    expect(page.get_by_label("BTC available")).to_have_text("0.00040000")


def over_cap_history(t):
    page = t.page
    txid = "c9" * 32
    driven(t, "address bind", "/internal/v1/address", {"account": t.account, "rail": cd.RAIL, "address": cd.BOUND})
    driven(t, "credit", "/internal/v1/credit", {"rail": cd.RAIL, "identity": cd.identity(50001, "c9"), "block": cd.block("0f", 300)})
    row = deposit(page, txid)
    expect(row).to_contain_text("0.00050001 BTC")
    expect(row).to_contain_text("over the deposit limit")
    expect(row).to_contain_text(fb_held())
    served = page.request.get("/v1/rails").json()
    def unsupported(route):
        route.fulfill(status=200, headers=NO_STORE,
                      json={"rails": [r for r in served.get("rails", []) if r.get("network") != cd.NETWORK]})
    page.route(RAILS_READ, unsupported)
    try:
        page.reload()
        trading(page)
        expect(deposit(page, txid)).to_contain_text("over the deposit limit")
        expect(deposit(page, txid)).to_contain_text(fb_held())
    finally:
        page.unroute(RAILS_READ)
    page.reload()
    trading(page)


def over_cap_address_fails(t):
    page = t.page
    txid = "ca" * 32
    driven(t, "address bind", "/internal/v1/address", {"account": t.account, "rail": cd.RAIL, "address": cd.BOUND})
    driven(t, "credit", "/internal/v1/credit", {"rail": cd.RAIL, "identity": cd.identity(50001, "ca"), "block": cd.block("10", 301)})
    expect(deposit(page, txid)).to_contain_text("over the deposit limit")
    def unavailable(route):
        route.fulfill(status=503, headers=NO_STORE, json={"code": "unavailable", "message": "unavailable"})
    page.route(ADDRESS_READ, unavailable)
    try:
        page.reload()
        trading(page)
        expect(deposit(page, txid)).to_contain_text("0.00050001 BTC")
        expect(deposit(page, txid)).to_contain_text("over the deposit limit")
        expect(deposit(page, txid)).to_contain_text(fb_held())
    finally:
        page.unroute(ADDRESS_READ)


def over_cap_address_slow(t):
    page = t.page
    txid = "cb" * 32
    driven(t, "address bind", "/internal/v1/address", {"account": t.account, "rail": cd.RAIL, "address": cd.BOUND})
    driven(t, "credit", "/internal/v1/credit", {"rail": cd.RAIL, "identity": cd.identity(50001, "cb"), "block": cd.block("11", 302)})
    expect(deposit(page, txid)).to_contain_text("over the deposit limit")
    held = []
    page.route(ADDRESS_READ, lambda route: held.append(route))
    try:
        page.reload()
        trading(page)
        expect(deposit(page, txid)).to_contain_text("0.00050001 BTC", timeout=10_000)
        expect(deposit(page, txid)).to_contain_text("over the deposit limit", timeout=10_000)
        expect(deposit(page, txid)).to_contain_text(fb_held(), timeout=10_000)
    finally:
        for route in held:
            route.abort()
        page.unroute(ADDRESS_READ)


def deposit_limits_before_any_deposit(t):
    page = t.page
    region = funds(page)
    expect(deposits(page)).to_have_count(0)
    expect(region.get_by_label("Deposit limits")).to_have_text(DEPOSIT_LIMITS)
    expect(page.get_by_role("region", name="Deposit", exact=True).get_by_label("Deposit limits")).to_be_visible()


def the_deposit_limits_show_the_cap_and_what_is_left_today(t):
    page = t.page
    served = page.request.get("/v1/rails").json()
    if not any(r.get("asset") == "BTC" and r.get("network") == cd.NETWORK for r in served.get("rails", [])):
        b.fail(f"/v1/rails has no BTC rail on {cd.NETWORK}: {served}")
    def capped(route):
        rails = []
        for rail in served.get("rails", []):
            rail = dict(rail)
            if rail.get("asset") == "BTC" and rail.get("network") == cd.NETWORK:
                rail["account_deposit_day_limit"] = "0.0005"
                rail["account_deposit_day_left"] = "0.0004"
                rail["day"] = "2026-12-26"
            rails.append(rail)
        route.fulfill(status=200, headers=NO_STORE, json={"rails": rails})
    page.route(RAILS_READ, capped)
    try:
        page.reload()
        trading(page)
        expect(funds(page).get_by_label("Deposit limits")).to_have_text(DEPOSIT_LIMITS_CAPPED)
    finally:
        page.unroute(RAILS_READ)


def held_deposit_shows_amount_reason_and_next_step_and_no_faucet(t):
    real = t.page.request.get("/v1/markets")
    if real.status != 200:
        b.fail(f"/v1/markets answered {real.status}: {real.text()[:200]}")
    markets = {**real.json(), "faucet": True}
    ctx, page = t.run.context()
    logged(ctx)
    try:
        page.route(MARKETS_READ, lambda route: route.fulfill(status=200, headers=NO_STORE, json=markets))
        page.goto("/")
        b.heading(page, "Sign in")
        make_account(page)
        account = b.session(page)["account"]
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(1)
        driven(t, "address bind", "/internal/v1/address", {"account": account, "rail": cd.RAIL, "address": BOUND_D})
        expect(funds(page).get_by_label("Your deposit address", exact=True)).to_have_text(BOUND_D)
        expect(funds(page).get_by_label("Deposit limits")).to_have_text(DEPOSIT_LIMITS)
        credit(t, BOUND_D, 50001, "e1", 310)
        row = deposit(page, "e1" * 32)
        expect(row).to_have_count(1)
        expect(row).to_contain_text("0.00050001 BTC")
        expect(row).to_contain_text("over the deposit limit")
        expect(row).to_contain_text(fb_held())
        held = held_row(page, "e1" * 32)
        expect(held).to_have_count(1)
        expect(held.locator("span").first).to_have_text(
            f"Needs operator review: 0.00050001 BTC, not credited (over the deposit limit). {NEXT_STEP}")
        if "will credit" in held.inner_text() or "send it back" in held.inner_text():
            b.fail("a held deposit still promises a credit or a return")
        expect(page.get_by_text(OLDER_PAGES_LINE, exact=True)).to_be_hidden()
        expect(page.get_by_label("BTC available")).to_have_text("0.00000000")
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(0)
        b.show(page, "Trade")
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(0)
    finally:
        ctx.close()


def fb_held():
    return NEXT_STEP


def two_holds_with_the_same_txid_on_different_networks_are_two_rows(t):
    real = t.page.request.get("/v1/markets")
    if real.status != 200:
        b.fail(f"/v1/markets answered {real.status}: {real.text()[:200]}")
    markets = {**real.json(), "faucet": True}
    ctx, page = t.run.context()
    logged(ctx)
    try:
        page.route(MARKETS_READ, lambda route: route.fulfill(status=200, headers=NO_STORE, json=markets))
        page.goto("/")
        b.heading(page, "Sign in")
        make_account(page)
        account = b.session(page)["account"]
        txid = "e5" * 32
        for network in ("bitcoin-regtest", "bitcoin-testnet4"):
            got = page.request.get(f"/v1/deposit-address?asset=BTC&network={network}")
            if got.status != 200:
                b.fail(f"the {network} deposit address request answered {got.status}: {got.text()[:200]}")
        driven(t, "address bind", "/internal/v1/address", {"account": account, "rail": REGTEST_RAIL, "address": REGTEST_ADDRESS})
        regtest_identity = {"amount": "50001", "k": 0, "network": "bitcoin-regtest", "to": REGTEST_ADDRESS,
                            "token": None, "txid": txid}
        driven(t, "credit", "/internal/v1/credit", {"rail": REGTEST_RAIL, "identity": regtest_identity, "block": cd.block("e6", 314)})
        driven(t, "address bind", "/internal/v1/address", {"account": account, "rail": cd.RAIL, "address": BOUND_D})
        expect(funds(page).get_by_label("Your deposit address", exact=True)).to_have_text(BOUND_D)
        credit(t, BOUND_D, 50001, "e5", 316)
        rows = held_rows(page).filter(has_text=f"Transaction {txid}")
        expect(rows).to_have_count(2)
        expect(rows.filter(has_text="0.00050001 BTC")).to_have_count(2)
    finally:
        ctx.close()


def a_credited_hold_is_no_longer_listed_and_the_faucet_returns(t):
    real = t.page.request.get("/v1/markets")
    if real.status != 200:
        b.fail(f"/v1/markets answered {real.status}: {real.text()[:200]}")
    markets = {**real.json(), "faucet": True}
    ctx, page = t.run.context()
    logged(ctx)
    try:
        page.route(MARKETS_READ, lambda route: route.fulfill(status=200, headers=NO_STORE, json=markets))
        page.goto("/")
        b.heading(page, "Sign in")
        make_account(page)
        account = b.session(page)["account"]
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(1)
        hold = {"asset": "BTC", "network": cd.NETWORK, "txid": "e6" * 32, "k": 0,
                "amount": "0.00050001", "state": "suspense", "reason": "over_limit",
                "block": {"hash": "e6" * 32, "height": 317},
                "time": "2026-11-21T01:02:00.000000Z"}
        state = {"credited": False}
        def deposits_list(route):
            if "before=" in route.request.url:
                route.fulfill(status=503, headers=NO_STORE, json={"code": "unavailable", "message": "unavailable"})
                return
            route.fulfill(status=200, headers=NO_STORE, json={
                "account": account, "pending": [], "pending_more": False, "next": None,
                "deposits": [], "held": [] if state["credited"] else [hold]})
        page.route(DEPOSITS_READ, deposits_list)
        page.reload()
        trading(page)
        expect(held_row(page, "e6" * 32)).to_have_count(1)
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(0)
        state["credited"] = True
        expect(held_row(page, "e6" * 32)).to_have_count(0, timeout=30_000)
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(1, timeout=30_000)
    finally:
        ctx.close()


def the_older_pages_line_shows_only_while_the_server_reports_more_held_deposits(t):
    ctx, page = t.run.context()
    logged(ctx)
    try:
        page.goto("/")
        b.heading(page, "Sign in")
        make_account(page)
        account = b.session(page)["account"]
        hold = {"asset": "BTC", "network": cd.NETWORK, "txid": "e7" * 32, "k": 0,
                "amount": "0.00050001", "state": "suspense", "reason": "over_limit",
                "block": {"hash": "e7" * 32, "height": 318},
                "time": "2026-11-21T01:02:00.000000Z"}
        old = {"asset": "BTC", "network": cd.NETWORK, "txid": "e9" * 32, "k": 0,
               "amount": "0.00005", "state": "credited", "reason": None,
               "block": {"hash": "e9" * 32, "height": 100},
               "time": "2026-11-20T01:02:00.000000Z"}
        state = {"more": True}
        def deposits_list(route):
            older = "before=" in route.request.url
            body = {"account": account, "pending": [], "pending_more": False,
                    "next": None if older else "older-page",
                    "deposits": [old], "held": [hold]}
            if state["more"] and not older:
                body["held_more"] = True
            route.fulfill(status=200, headers=NO_STORE, json=body)
        page.route(DEPOSITS_READ, deposits_list)
        page.reload()
        trading(page)
        expect(held_row(page, "e7" * 32)).to_have_count(1)
        expect(page.get_by_text(OLDER_PAGES_LINE, exact=True)).to_be_visible()
        state["more"] = False
        expect(page.get_by_text(OLDER_PAGES_LINE, exact=True)).to_be_hidden(timeout=30_000)
        expect(held_row(page, "e7" * 32)).to_have_count(1)
    finally:
        ctx.close()


def an_older_held_deposit_shows_and_hides_the_faucet_after_a_reload(t):
    real = t.page.request.get("/v1/markets")
    if real.status != 200:
        b.fail(f"/v1/markets answered {real.status}: {real.text()[:200]}")
    markets = {**real.json(), "faucet": True}
    ctx, page = t.run.context()
    logged(ctx)
    try:
        page.route(MARKETS_READ, lambda route: route.fulfill(status=200, headers=NO_STORE, json=markets))
        page.goto("/")
        b.heading(page, "Sign in")
        make_account(page)
        account = b.session(page)["account"]
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(1)
        hold = {"asset": "BTC", "network": cd.NETWORK, "txid": "e8" * 32, "k": 0,
                "amount": "0.00050001", "state": "suspense", "reason": "over_limit",
                "block": {"hash": "e8" * 32, "height": 319},
                "time": "2026-11-21T01:02:00.000000Z"}
        newer = {"asset": "BTC", "network": cd.NETWORK, "txid": "ea" * 32, "k": 0,
                 "amount": "0.00005", "state": "credited", "reason": None,
                 "block": {"hash": "ea" * 32, "height": 400},
                 "time": "2026-11-22T01:02:00.000000Z"}
        def deposits_list(route):
            older = "before=" in route.request.url
            route.fulfill(status=200, headers=NO_STORE, json={
                "account": account, "pending": [], "pending_more": False,
                "next": None if older else "older-page",
                "deposits": [] if older else [newer],
                "held": [hold]})
        page.route(DEPOSITS_READ, deposits_list)
        page.reload()
        trading(page)
        expect(held_row(page, "e8" * 32)).to_have_count(1)
        expect(held_row(page, "e8" * 32)).to_contain_text(NEXT_STEP)
        expect(deposit(page, "e8" * 32)).to_have_count(0)
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(0)
        expect(page.get_by_text(OLDER_PAGES_LINE, exact=True)).to_be_hidden()
    finally:
        ctx.close()


def a_held_btc_deposit_hides_the_faucet_with_a_usdt_balance(t):
    real = t.page.request.get("/v1/markets")
    if real.status != 200:
        b.fail(f"/v1/markets answered {real.status}: {real.text()[:200]}")
    markets = {**real.json(), "faucet": True}
    ctx, page = t.run.context()
    logged(ctx)
    try:
        page.route(MARKETS_READ, lambda route: route.fulfill(status=200, headers=NO_STORE, json=markets))
        page.goto("/")
        b.heading(page, "Sign in")
        make_account(page)
        account = b.session(page)["account"]
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(1)
        driven(t, "address bind", "/internal/v1/address", {"account": account, "rail": USDT_RAIL, "address": USDT_ADDRESS})
        usdt_identity = {"amount": "2000000", "k": 0, "network": "ethereum-sepolia", "to": USDT_ADDRESS,
                         "token": USDT_TOKEN, "txid": "e4" * 32}
        driven(t, "credit", "/internal/v1/credit", {"rail": USDT_RAIL, "identity": usdt_identity, "block": cd.block("e4", 311)})
        expect(page.get_by_label("USDT available")).to_have_text("2.000000")
        driven(t, "address bind", "/internal/v1/address", {"account": account, "rail": cd.RAIL, "address": BOUND_F})
        expect(funds(page).get_by_label("Your deposit address", exact=True)).to_have_text(BOUND_F)
        credit(t, BOUND_F, 50001, "e3", 313)
        expect(deposit(page, "e3" * 32)).to_contain_text("over the deposit limit")
        expect(page.get_by_label("BTC available")).to_have_text("0.00000000")
        expect(page.get_by_role("button", name="Claim faucet")).to_have_count(0)
    finally:
        ctx.close()


def history_to_the_end(t):
    page = t.page
    txids = [f"{n:02x}" * 32 for n in range(0x10, 0x10 + OLDER)]
    for n, txid in enumerate(txids):
        driven(t, "credit", "/internal/v1/credit", {"rail": cd.RAIL, "identity": cd.identity(5000, txid[:2]),
                                                    "block": cd.block(f"{0x30 + n:02x}", 110 + n)})
    expect(deposit(page, txids[-1])).to_have_count(1)
    total = 3 + OLDER
    older = page.get_by_role("button", name="Show older")
    expect(older).to_be_visible()
    if deposits(page).count() >= total:
        b.fail(f"the first page shows all {total} deposits; no page boundary was crossed")
    clicks = 0
    while older.is_visible():
        clicks += 1
        if clicks > total:
            b.fail("Show older never reached the end")
        older.click()
        page.wait_for_timeout(300)
    expect(deposits(page)).to_have_count(total)
    for txid in [*txids, "a1" * 32, "a2" * 32, "a3" * 32]:
        expect(deposit(page, txid)).to_have_count(1)
    page.wait_for_timeout(6000)
    expect(deposits(page)).to_have_count(total)


def held(t):
    page = t.page
    expect(page.get_by_label("BTC held for withdrawals")).to_have_text("0.00000000")
    until_room(t, 2)
    csrf = b.session(page)["csrf"]
    body = {"asset": "BTC", "network": "bitcoin-testnet4", "to": "tb1pqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqkgkkf5",
            "amount": "0.0001", "client_id": 4242}
    for _ in range(RESUMING_TRIES):
        answer = page.request.post("/v1/withdrawals", data=json.dumps(body),
                                   headers={"Content-Type": "application/json", "Origin": b.BASE, "X-CSRF-Token": csrf})
        if answer.status != 503 or answer.json().get("code") != "resuming":
            break
        page.wait_for_timeout(RESUMING_WAIT_MS)
    if answer.status not in (200, 201):
        b.fail(f"the withdrawal request answered {answer.status}: {answer.text()}")
    given = page.request.get("/v1/balance").json()["btc_held"]
    if given != "0.0001":
        b.fail(f"the exchange gives btc_held {given!r}")
    expect(page.get_by_label("BTC held for withdrawals")).to_have_text(btc8(given))
    expect(page.get_by_label("BTC available")).to_have_text("0.00030000")


def last_good(t, pattern):
    done = [r["done"] for r in t.run.timeline.values() if r["status"] == 200 and pattern.match(b.BASE + r["path"]) and r["done"]]
    return max(done) if done else None


def failed_read(t):
    page = t.page
    region = funds(page)
    freshness = region.get_by_label("Funds freshness")
    expect(freshness).to_have_text("")
    shown = deposits(page).count()
    page.route(DEPOSITS_READ, lambda route: route.abort())
    try:
        expect(freshness).to_have_text(FRESH_FAIL)
        good = last_good(t, DEPOSITS_READ)
        if region.get_by_text(NOT_CURRENT, exact=True).count() and time.monotonic() - good < STALE_S:
            b.fail("funds are called not current before 30 s without a good read")
        expect(region.get_by_text(NOT_CURRENT, exact=True)).to_be_visible(timeout=(STALE_S + 15) * 1000)
        waited = time.monotonic() - good
        if waited < STALE_S - 1:
            b.fail(f"funds were called not current {waited:.1f} s after the last good read, before 30 s")
        expect(deposits(page)).to_have_count(shown)
    finally:
        page.unroute(DEPOSITS_READ)
    expect(freshness).to_have_text("", timeout=90_000)
    expect(region.get_by_text(NOT_CURRENT, exact=True)).to_have_count(0)


def limit_change(t):
    page = t.page
    mark(page)
    line = funds(page).get_by_label("Withdrawal limits")
    expect(line).to_have_text(limits_line("0.0005"))
    change = json.loads((FUNDS / "limits-change.json").read_text())
    status, answer = t.operator.call("POST", "/operator/v1/limits_change", change)
    if status != 200:
        b.fail(f"the operator's limits change answered {status}: {answer}")
    expect(line).to_have_text(limits_line("0.0004"))
    same_page(page, "the limit change")
    page.route(RAILS_READ, lambda route: route.fulfill(status=503, headers={"Cache-Control": "no-store"},
                                                       json={"code": "unavailable", "message": "unavailable"}))
    try:
        expect(line).to_have_text(re.compile(r"Your BTC limit is 0\.0004 a day .* \(not current\)$"))
    finally:
        page.unroute(RAILS_READ)
    expect(line).to_have_text(limits_line("0.0004"), timeout=90_000)
    same_page(page, "the failed rails read")


DESTS = ["tb1qyysjzgfpyysjzgfpyysjzgfpyysjzgfprc3ews", "tb1qyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zjuhu9x",
         "tb1qyv3jxgeryv3jxgeryv3jxgeryv3jxgernvka08", "tb1qysjzgfpyysjzgfpyysjzgfpyysjzgfpynu3cgm",
         "tb1qy5jj2ff9y5jj2ff9y5jj2ff9y5jj2ff9jvsez6", "tb1qycnzvf3xycnzvf3xycnzvf3xycnzvf3xrgkufv",
         "tb1qyunjwfe8yunjwfe8yunjwfe8yunjwfe8zchard", "tb1q9q5zs2pg9q5zs2pg9q5zs2pg9q5zs2pgdq9f85"]
BOUND_B = "tb1q9y5jj2ff9y5jj2ff9y5jj2ff9y5jj2ffvsygd4"
BOUND_C = "tb1q9g4z52329g4z52329g4z52329g4z5232a5zdxr"
BOUND_D = "tb1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3q0sl5k7"
BOUND_F = "tb1qxvenxvenxvenxvenxvenxvenxvenxvenqzqps5"
USDT_RAIL = "USDT/ethereum-sepolia"
USDT_TOKEN = "0x5fbdb2315678afecb367f032d93f642f64180aa3"
USDT_ADDRESS = "0x1111111111111111111111111111111111111111"
REGTEST_RAIL = "BTC/bitcoin-regtest"
REGTEST_ADDRESS = "bcrt1qdepositaddressforaccountaaaaaaaaaa"
TESTNET_VECTORS = ["tb1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3q0sl5k7",
                   "tb1qqqqqp399et2xygdj5xreqhjjvcmzhxw4aywxecjdzew6hylgvsesrxh6hy",
                   "tb1pqqqqp399et2xygdj5xreqhjjvcmzhxw4aywxecjdzew6hylgvsesf3hn0c",
                   "mipcBbFg9gMiCh81Kj8tqqdgoZub1ZJRfn", "2MzQwSSnBHWHqSAqtTVQ6v47XtaisrJa1Vc", *DESTS]
MAINNET_VECTORS = ["BC1QW508D6QEJXTDG4Y5R3ZARVARY0C5XW7KV8F3T4",
                   "bc1pw508d6qejxtdg4y5r3zarvary0c5xw7kw508d6qejxtdg4y5r3zarvary0c5xw7kt5nd6y", "BC1SW50QGDZ25J",
                   "bc1zw508d6qejxtdg4y5r3zarvaryvaxxpcs", "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqzk5jj0",
                   "1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2", "3J98t1WpEZ73CNmQviecrnyiWrnqRhWNLy"]
INVALID_VECTORS = ["tc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vq5zuyut",
                   "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqh2y7hd",
                   "tb1z0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vqglt7rf",
                   "BC1S0XLXVLHEMJA6C4DQV22UAPCTQUPFHLXM9H8Z3K2E72Q4K9HCZ7VQ54WELL", "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kemeawh",
                   "tb1q0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vq24jc47",
                   "bc1p38j9r5y49hruaue7wxjce0updqjuyyx0kh56v8s25huc6995vvpql3jow4",
                   "BC130XLXVLHEMJA6C4DQV22UAPCTQUPFHLXM9H8Z3K2E72Q4K9HCZ7VQ7ZWS8R", "bc1pw5dgrnzv",
                   "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7v8n0nx0muaewav253zgeav",
                   "BC1QR508D6QEJXTDG4Y5R3ZARVARYV98GJ9P", "tb1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vq47Zagq",
                   "bc1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7v07qwwzcrf",
                   "tb1p0xlxvlhemja6c4dqv22uapctqupfhlxm9h8z3k2e72q4k9hcz7vpggkg4j", "bc1gmk9yu",
                   "tc1qw508d6qejxtdg4y5r3zarvary0c5xw7kg3g4ty", "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t5",
                   "BC13W508D6QEJXTDG4Y5R3ZARVARY0C5XW7KN40WF2", "bc1rw5uspcuh",
                   "bc10w508d6qejxtdg4y5r3zarvary0c5xw7kw508d6qejxtdg4y5r3zarvary0c5xw7kw5rljs90",
                   "tb1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3q0sL5k7", "bc1zw508d6qejxtdg4y5r3zarvaryvqyzf3du",
                   "tb1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3pjxtptv",
                   "bcrt1qxvenxvenxvenxvenxvenxvenxvenxvenztev8a", "1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN3", ""]
WITHDRAW = "Withdraw BTC on Bitcoin testnet4"
TO_LABEL = "Address (Bitcoin testnet4)"
AMOUNT_LABEL = "Amount (BTC)"
REAL = "This is a real-bitcoin address. Only testnet4 addresses are taken here."
NOT_TESTNET4 = "This is not a Bitcoin testnet4 address."
FORMAT = "The amount must be a number of BTC with at most 8 decimal places."
BELOW = "The amount is below the minimum of 0.0001 BTC."
STALE = "Your balance is not current; wait for it to update."
NETWORKS = "This page cannot tell a testnet4 address from a testnet3 or signet one. Coins sent to the wrong test network are lost."
TICK = "This address is from my testnet4 wallet"
CHANGED = "Your withdrawals changed; review again."
NOTHING = "Nothing to check"
NO_LOCKS = "This browser cannot make withdrawals safely here; use a current Chrome, Edge, Firefox or Safari."
REQUESTED = re.compile(r"^Withdrawal requested \(number \d+\)\.$")
WORDS = {
    "insufficient": "Not enough available BTC; your balance changed. Review again.",
    "limit": "Over your BTC withdrawal limit for today (UTC), or the exchange's.",
    "paused": "Withdrawals of BTC are paused by the exchange; try later.",
    "frozen": "Your account is frozen; contact the operator.",
    "clock": "Withdrawals are paused: the exchange's clock is not trusted.",
    "rate": "Too many withdrawal requests; wait a minute.",
}
WITHDRAWALS = re.compile(r".*/v1/withdrawals(\?.*)?$")
POST = b.BASE + "/v1/withdrawals"
NO_STORE = {"Cache-Control": "no-store"}
NO_LOCKS_SCRIPT = "delete Navigator.prototype.locks;"
LIMIT_EMISSION_S = 12
OLDER_ROWS = 11
RESUMING_TRIES = 30
RESUMING_WAIT_MS = 1000
LIMIT_TOLERANCE_S = 48
ACCOUNT_RATE = 20
PAGE_SHARE = 4
PAGE_REFRESH = 8
PAGE_LOAD = 11
SIGN_IN_BOUND_S = 6
SPENT = {}
SENT = {}
TABS = {}
STARTS = {}


def spent(ctx):
    SPENT.setdefault(id(ctx), []).append(time.monotonic())


def pace(t, calls):
    due = 0.0
    for at in sorted(SPENT.get(id(t.ctx), [])):
        due = max(due, at) + LIMIT_EMISSION_S
    ready_at = due + LIMIT_EMISSION_S * (calls - 1) - LIMIT_TOLERANCE_S + 1
    while time.monotonic() < ready_at:
        t.page.wait_for_timeout(250)
    return awake(t)


def tab(page):
    labels = TABS.setdefault(id(page.context), {})
    if id(page) not in labels:
        labels[id(page)] = f"tab {len(labels)}"
    return labels[id(page)]


def logged(ctx):
    log = SENT.setdefault(id(ctx), [])
    marks = {}
    watched = set()

    def who(r):
        try:
            return tab(r.frame.page)
        except Exception:
            return "worker"

    def watch(page):
        if id(page) in watched:
            return page
        watched.add(id(page))
        tab(page)
        for name in ("goto", "reload"):
            def nav(*args, _real=getattr(page, name), _name=name, **kwargs):
                to = args[0] if args else kwargs.get("url")
                app = page.url == b.BASE + "/" if _name == "reload" else to in ("/", b.BASE + "/")
                if app:
                    room(ctx, page, PAGE_LOAD, f"page {_name}", but=page)
                    STARTS[id(page)] = len(log)
                return _real(*args, **kwargs)
            setattr(page, name, nav)
        return page

    def sent(r):
        if "/v1/" in r.url:
            marks[id(r)] = [time.monotonic(), None, f"{r.method} {r.url.removeprefix(b.BASE)}", who(r), None]
            log.append(marks[id(r)])

    def answered(r):
        mark = marks.get(id(r.request))
        if mark is not None:
            mark[4] = r.status

    def done(r):
        mark = marks.pop(id(r), None)
        if mark is not None:
            mark[1] = time.monotonic()

    ctx.on("request", sent)
    ctx.on("response", answered)
    ctx.on("requestfinished", done)
    ctx.on("requestfailed", done)
    ctx.on("page", watch)
    for page in ctx.pages:
        watch(page)
    ctx.new_page = lambda *args, _real=ctx.new_page, **kwargs: watch(_real(*args, **kwargs))
    api = ctx.request
    for name in ("get", "post", "delete"):
        def call(url, *args, _real=getattr(api, name), _name=name, **kwargs):
            mark = [time.monotonic(), None, f"{_name.upper()} {url}", "harness", None]
            log.append(mark)
            try:
                answer = _real(url, *args, **kwargs)
                mark[4] = answer.status
                return answer
            finally:
                mark[1] = time.monotonic()
        setattr(api, name, call)


def busiest(t):
    log = [e for e in SENT.get(id(t.ctx), []) if e[0] >= t.began]
    if not log:
        return
    best = max(range(len(log)), key=lambda i: len([e for e in log if log[i][0] <= e[0] < log[i][0] + 1]))
    window = [e for e in log if log[best][0] <= e[0] < log[best][0] + 1]
    print(f"WAITED: the account's busiest second in this check sent {len(window)} /v1 requests, "
          f"{len([e for e in log if e[4] == 429])} of the check's {len(log)} were answered 429:", flush=True)
    for at, finished, what, source, status in window:
        took = "unanswered" if finished is None else f"{finished - at:.3f} s"
        print(f"WAITED:   +{at - log[best][0]:.3f} s {source} {what} -> {status} ({took})", flush=True)


def lately(ctx):
    now = time.monotonic()
    n = 0
    for at, done, *_ in reversed(SENT.get(id(ctx), [])):
        if at < now - 1 - SIGN_IN_BOUND_S:
            break
        if done is None or done > now - 1:
            n += 1
    return n


def app_pages(ctx, but=None):
    return [p for p in ctx.pages if p is not but and p.url.split("#")[0] == b.BASE + "/"]


def screen_of(page):
    try:
        return page.evaluate("document.querySelector('#app > section > h2')?.textContent ?? ''")
    except Exception:
        return ""


def starting(ctx, page):
    if id(page) not in STARTS or screen_of(page) not in ("", "Trading"):
        return 0
    mine = [e for e in SENT.get(id(ctx), [])[STARTS[id(page)]:] if e[3] == tab(page)]
    if any(what.startswith("GET /v1/withdrawals") and finished is not None or what == "GET /v1/session" and status not in (None, 200)
           for _, finished, what, _, status in mine):
        return 0
    return PAGE_LOAD - len(mine)


def owed(ctx, but=None):
    return sum(max(PAGE_SHARE, starting(ctx, p)) for p in app_pages(ctx, but))


def room(ctx, waiter, calls, what, but=None):
    deadline = time.monotonic() + b.WAIT_MS / 1000
    while ACCOUNT_RATE - lately(ctx) - owed(ctx, but) < calls:
        if time.monotonic() > deadline:
            b.fail(f"harness fault: within {b.WAIT_MS // 1000} s the account's last second never left room for the {calls} reads of "
                   f"a {what} under its {ACCOUNT_RATE} a second limiter: {lately(ctx)} requests, {len(app_pages(ctx, but))} other open "
                   f"pages owing {owed(ctx, but)}")
        waiter.wait_for_timeout(50)


def until_room(t, calls):
    room(t.ctx, t.page, calls, "set-up call")


def not_rate(t, answer, what):
    if answer.status == 429 and (answer.json() or {}).get("code") == "rate":
        b.fail(f"harness fault: the set-up {what} met the account's {ACCOUNT_RATE} a second limiter after the harness counted "
               f"{lately(t.ctx)} requests in the last second and {len(app_pages(t.ctx))} open pages: {answer.text()}")


def awake(t):
    page = t.page
    until_room(t, 2)
    signed_in = page.request.get("/v1/session")
    not_rate(t, signed_in, "session read")
    if signed_in.status != 200:
        return None
    csrf = signed_in.json()["csrf"]
    for _ in range(RESUMING_TRIES):
        until_room(t, 1)
        answer = page.request.post("/v1/faucet", headers={"Origin": b.BASE, "X-CSRF-Token": csrf})
        not_rate(t, answer, "faucet claim")
        code = (answer.json() or {}).get("code")
        if (answer.status, code) == (409, "faucet_empty"):
            return answer
        if (answer.status, code) != (503, "resuming"):
            b.fail(f"the faucet claim that takes the first write after a pause answered {answer.status}: {answer.text()}")
        page.wait_for_timeout(RESUMING_WAIT_MS)
    b.fail(f"the exchange answered 503 resuming to {RESUMING_TRIES} writes in a row")


def unknown(amount, to):
    return f"Your withdrawal may or may not have been taken: {amount} BTC to {to}."


def confirmation(amount, to):
    return f"Send {amount} BTC on Bitcoin testnet4 to {to}? Fee: none. This cannot be undone once it is sent."


def withdraw(page):
    return page.get_by_role("region", name="Withdraw")


def says(page, text):
    return withdraw(page).get_by_text(text, exact=True)


def wrows(page):
    return page.get_by_role("list", name="Withdrawals").get_by_role("listitem")


def wrow(page, wid):
    return wrows(page).filter(has_text=f"Withdrawal {wid}:")


def review(page, to, amount):
    region = withdraw(page)
    done = region.get_by_role("button", name="Done", exact=True)
    if done.count():
        done.click()
    region.get_by_label(TO_LABEL, exact=True).fill(to)
    region.get_by_label(AMOUNT_LABEL, exact=True).fill(amount)
    b.write(page, region.get_by_role("button", name="Review", exact=True))


TICKS = []
CONTRAST = b.Contrast()
LAYOUT = __import__("layout_browser")


def confirm(page, to, amount):
    review(page, to, amount)
    expect(says(page, confirmation(amount, to))).to_be_visible()
    expect(says(page, NETWORKS)).to_be_visible()
    tick = withdraw(page).get_by_label(TICK, exact=True)
    box = tick.bounding_box()
    TICKS.append((box["width"], box["height"]))
    if not CONTRAST.count:
        for scheme in ("light", "dark"):
            page.emulate_media(color_scheme=scheme)
            CONTRAST.measure(page, scheme, "withdrawal confirmation on the Funds view", ("label", "button", ".pill-test", ".topnav a[aria-current]", ".balances dd"))
            n, bad = page.evaluate(LAYOUT.GAPS, LAYOUT.form_token(page))
            if bad or not n:
                CONTRAST.problems.append(f"FL1 labels_keep_clear_of_their_fields on the Funds withdrawal confirmation, {scheme}: {n} labels; {bad}")
        page.emulate_media(color_scheme="no-override")
    tick.check()


def send(page):
    return withdraw(page).get_by_role("button", name="Send withdrawal", exact=True)


def check_button(page):
    return withdraw(page).get_by_role("button", name="Check", exact=True)


def posts(t):
    return [r for r in t.run.requests if r.method == "POST" and r.url == POST]


def harness_read(page, path, what):
    room(page.context, page, PAGE_REFRESH - PAGE_SHARE + 1, what)
    answer = page.request.get(path)
    if answer.status == 429 and (answer.json() or {}).get("code") == "rate":
        b.fail(f"harness fault: the {what} met the account's {ACCOUNT_RATE} a second limiter after the harness counted "
               f"{lately(page.context)} requests in the last second and {len(app_pages(page.context))} open pages: {answer.text()}")
    return answer


def listed(page):
    out, before = [], None
    while True:
        answer = harness_read(page, "/v1/withdrawals?limit=100" + (f"&before={before}" if before else ""), "withdrawals read")
        if answer.status != 200:
            b.fail(f"GET /v1/withdrawals answered {answer.status}: {answer.text()}")
        v = answer.json()
        out += v["withdrawals"]
        if v.get("next") is None:
            return out
        before = v["next"]


def by_client(page, client_id):
    return [w for w in listed(page) if w["client_id"] == client_id]


def intent(page, account):
    raw = page.evaluate("(k) => localStorage.getItem(k)", f"fbx-withdrawal-intent:{account}")
    return None if raw is None else json.loads(raw)


def raw_intent(page, account):
    raw = page.evaluate("(k) => window.__realGet.call(localStorage, k)", f"fbx-withdrawal-intent:{account}")
    return None if raw is None else json.loads(raw)


def bound(stored, account):
    return {**stored, "expect_account": account}


def direct(page, body):
    csrf = b.session(page)["csrf"]
    spent(page.context)
    return page.request.post("/v1/withdrawals", data=json.dumps({"asset": "BTC", "network": cd.NETWORK, **body}),
                             headers={"Content-Type": "application/json", "Origin": b.BASE, "X-CSRF-Token": csrf})


def direct_cancel(page, wid):
    csrf = b.session(page)["csrf"]
    spent(page.context)
    return page.request.delete(f"/v1/withdrawals/{wid}", headers={"Origin": b.BASE, "X-CSRF-Token": csrf})


def locks(page):
    return page.evaluate("navigator.locks.query().then((q) => [q.held.length, q.pending.length])")


def until_locks(page, held, pending):
    deadline = time.monotonic() + 30
    while locks(page) != [held, pending]:
        if time.monotonic() > deadline:
            b.fail(f"the withdrawal lock never reached {held} held and {pending} waiting: {locks(page)}")
        page.wait_for_timeout(50)


def until_waiting(page):
    deadline = time.monotonic() + 30
    while not (page.evaluate("document.getElementById('app').getAttribute('aria-busy')") == "true" and locks(page)[1] >= 1):
        if time.monotonic() > deadline:
            b.fail(f"the tab never waited for the withdrawal lock: {locks(page)}")
        page.wait_for_timeout(50)


def one_of(first, second):
    deadline = time.monotonic() + 30
    while not (first.count() or second.count()):
        if time.monotonic() > deadline:
            b.fail("neither tab showed the expected words within 30 s")
        first.page.wait_for_timeout(50)


def taken(t, page, button):
    with page.expect_response(lambda r: r.url == POST and r.request.method == "POST") as answer:
        b.write(page, button)
    for _ in range(RESUMING_TRIES):
        got = answer.value
        if got.status != 503 or (got.json() or {}).get("code") != "resuming":
            return got
        t.resuming += 1
        expect(check_button(page)).to_be_visible()
        page.wait_for_timeout(RESUMING_WAIT_MS)
        if page.context is t.ctx:
            pace(t, 1)
        with page.expect_response(lambda r: r.url == POST and r.request.method == "POST") as answer:
            b.write(page, check_button(page))
    b.fail(f"the exchange answered 503 resuming {RESUMING_TRIES} times in a row")


def requested(t, page, timeout=60):
    deadline = time.monotonic() + timeout
    while not says(page, REQUESTED).count():
        if time.monotonic() > deadline:
            b.fail(f"the page never said the withdrawal was requested within {timeout} s")
        last = [a for a in t.run.answers if a[0] == "POST" and a[1] == POST][-1:]
        if check_button(page).count() and last and last[0][2] == 503:
            t.resuming += 1
            page.wait_for_timeout(RESUMING_WAIT_MS)
            taken(t, page, check_button(page))
        page.wait_for_timeout(100)


def hold_answer(page):
    page.evaluate("window.__holdKind('write')")


def held_answer(page):
    b.until(page, "window.__held > 0")
    page.evaluate("window.__hold = null")


def release_answer(page):
    page.evaluate("window.__hold = null; window.__release()")


def lose_before_server(page):
    lost = []

    def abort(route):
        if route.request.method != "POST" or lost:
            route.continue_()
            return
        lost.append(route.request.post_data)
        route.abort()

    page.route(WITHDRAWALS, abort)
    return lost


def burst_to_rate(page):
    for _ in range(12):
        if direct(page, {"to": DESTS[0], "amount": "0.000000001", "client_id": 1}).status == 429:
            return
    b.fail("twelve refused withdrawal calls in a row never reached 429 rate")


def credit(t, account_to, sats, tag, height):
    identity = {**cd.identity(sats, tag), "to": account_to}
    driven(t, "credit", "/internal/v1/credit", {"rail": cd.RAIL, "identity": identity, "block": cd.block(tag, height)})


def limits(t, name):
    change = json.loads((FUNDS / name).read_text())
    status, answer = t.operator.call("POST", "/operator/v1/limits_change", change)
    if status != 200:
        b.fail(f"the operator's {name} answered {status}: {answer}")


def make_account(page):
    email = f"page-{secrets.token_hex(6)}@example.test"
    password = secrets.token_urlsafe(18)
    page.get_by_role("button", name="Create an account").click()
    b.heading(page, "Sign up")
    page.get_by_label("Email").fill(email)
    page.get_by_label("Password").fill(password)
    page.get_by_role("button", name="Sign up").click()
    b.heading(page, "Verify your email")
    b.verify(page, b.mail_codes(email, 1)[-1])
    b.sign_in(page, email, password)
    b.heading(page, "Second factor")
    secret = page.get_by_label("Authenticator secret").inner_text().strip()
    step = b.step_after(0)
    page.get_by_label("Code").fill(b.totp(secret, step))
    page.get_by_role("button", name="Enrol").click()
    trading(page)
    return {"email": email, "password": password, "secret": secret, "step": step}


def sign_in_again(page, creds):
    b.sign_in(page, creds["email"], creds["password"])
    creds["step"] = b.second_factor(page, creds["secret"], creds["step"])
    b.show(page, "Funds")


def sign_out(page):
    page.get_by_role("button", name="Sign out").click()
    b.heading(page, "Sign in")


def other_account(t, bound, sats, tag, height):
    ctx, page = t.run.context()
    logged(ctx)
    page.goto("/")
    b.heading(page, "Sign in")
    creds = make_account(page)
    account = b.session(page)["account"]
    expect(funds(page).get_by_text(BEING_MADE, exact=True)).to_be_visible()
    driven(t, "address bind", "/internal/v1/address", {"account": account, "rail": cd.RAIL, "address": bound})
    expect(funds(page).get_by_label("Your deposit address", exact=True)).to_have_text(bound)
    credit(t, bound, sats, tag, height)
    expect(page.get_by_label("BTC available")).to_have_text(b.btc(sats))
    return ctx, page, creds, account


def withdrawals_ready(t):
    page = t.page
    limits(t, "limits-change-2.json")
    expect(funds(page).get_by_label("Withdrawal limits")).to_have_text(limits_line("0.1"))
    credit(t, cd.BOUND, 2_000_000, "f0", 200)
    expect(page.get_by_label("BTC available")).to_have_text("0.02030000")
    expect(withdraw(page).get_by_role("heading", name=WITHDRAW, exact=True)).to_be_visible()


def address_vectors(t):
    got = t.page.evaluate("(all) => Promise.all(all.map((a) => window.fbxAddress(a)))",
                          [*TESTNET_VECTORS, *MAINNET_VECTORS, *INVALID_VECTORS])
    want = ["testnet"] * len(TESTNET_VECTORS) + ["mainnet"] * len(MAINNET_VECTORS) + ["invalid"] * len(INVALID_VECTORS)
    wrong = [(a, g, w) for a, g, w in zip([*TESTNET_VECTORS, *MAINNET_VECTORS, *INVALID_VECTORS], got, want) if g != w]
    if wrong:
        b.fail(f"the page's address check disagrees with the BIP-173/BIP-350 vectors: {wrong}")


def server_refusals(t):
    page = t.page
    pace(t, 5)
    cases = [("address", {"to": MAINNET_VECTORS[0].lower(), "amount": "0.0001", "client_id": 5101}, 400),
             ("amount", {"to": DESTS[0], "amount": "0.000100001", "client_id": 5102}, 400),
             ("rail", {"to": DESTS[0], "amount": "0.0001", "client_id": 5103, "network": "bitcoin"}, 400)]
    for code, body, status in cases:
        answer = direct(page, body)
        if (answer.status, answer.json().get("code")) != (status, code):
            b.fail(f"a withdrawal with a bad {code} answered {answer.status}: {answer.text()}")
    first = direct(page, {"to": DESTS[0], "amount": "0.0001", "client_id": 5104})
    clash = direct(page, {"to": DESTS[0], "amount": "0.0002", "client_id": 5104})
    if first.status != 201 or (clash.status, clash.json().get("code")) != (409, "client_id"):
        b.fail(f"a repeated client_id with another amount answered {first.status} then {clash.status}: {clash.text()}")
    t.x = first.json()["id"]
    before = len(posts(t))
    for to, amount, words in ((cases[0][1]["to"], "0.0001", REAL), (DESTS[0], cases[1][1]["amount"], FORMAT)):
        review(page, to, amount)
        expect(says(page, words)).to_be_visible()
    if len(posts(t)) != before:
        b.fail("the page sent an address or amount the exchange refuses")


def bad_addresses(t):
    page = t.page
    before = len(posts(t))
    for to, words in ((MAINNET_VECTORS[0], REAL), (MAINNET_VECTORS[5], REAL), ("bcrt1qxvenxvenxvenxvenxvenxvenxvenxvenztev8a", NOT_TESTNET4),
                      (DESTS[1][:-1] + ("q" if DESTS[1][-1] != "q" else "p"), NOT_TESTNET4)):
        review(page, to, "0.0001")
        expect(says(page, words)).to_be_visible()
        expect(send(page)).to_have_count(0)
    if len(posts(t)) != before:
        b.fail("a refused address sent a withdrawal")


def bad_amounts(t):
    page = t.page
    before = len(posts(t))
    for amount, words in (("0.00009", BELOW), ("0.000100001", FORMAT), ("1e-4", FORMAT), ("-0.0001", FORMAT),
                          ("1", "The amount is more than your available 0.0202 BTC.")):
        review(page, DESTS[1], amount)
        expect(says(page, words)).to_be_visible()
        expect(send(page)).to_have_count(0)
    if len(posts(t)) != before:
        b.fail("a refused amount sent a withdrawal")


def stale_balance(t):
    page = t.page
    before = len(posts(t))
    balance = re.compile(r".*/v1/balance$")
    page.route(balance, lambda route: route.fulfill(status=503, headers=NO_STORE, json={"code": "unavailable", "message": "unavailable"}))
    try:
        review(page, DESTS[1], "0.0001")
        expect(says(page, STALE)).to_be_visible()
        expect(send(page)).to_have_count(0)
        good = last_good(t, balance)
        while time.monotonic() - good < 11:
            page.wait_for_timeout(200)
        review(page, DESTS[1], "0.0001")
        expect(says(page, STALE)).to_be_visible()
        expect(send(page)).to_have_count(0)
    finally:
        with page.expect_response(lambda r: r.url == b.BASE + "/v1/balance" and r.status == 200):
            page.unroute(balance)
    review(page, DESTS[1], "0.0001")
    expect(says(page, confirmation("0.0001", DESTS[1]))).to_be_visible()
    withdraw(page).get_by_role("button", name="Edit", exact=True).click()
    if len(posts(t)) != before:
        b.fail("a stale or failed balance read let a withdrawal out")


def tick_box(t):
    page = t.page
    before = len(posts(t))
    review(page, DESTS[1], "0.0001")
    expect(says(page, confirmation("0.0001", DESTS[1]))).to_be_visible()
    expect(says(page, NETWORKS)).to_be_visible()
    expect(send(page)).to_be_disabled()
    send(page).click(force=True)
    page.wait_for_timeout(300)
    if len(posts(t)) != before:
        b.fail("Send withdrawal sent before the testnet4 box was ticked")
    withdraw(page).get_by_label(TICK, exact=True).check()
    expect(send(page)).to_be_enabled()
    withdraw(page).get_by_label(TICK, exact=True).uncheck()
    expect(send(page)).to_be_disabled()
    withdraw(page).get_by_role("button", name="Edit", exact=True).click()


def edit_or_leave(t):
    page = t.page
    before = len(posts(t))
    confirm(page, DESTS[1], "0.0001")
    withdraw(page).get_by_role("button", name="Edit", exact=True).click()
    expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_be_visible()
    expect(send(page)).to_have_count(0)
    confirm(page, DESTS[1], "0.0001")
    page.reload()
    trading(page)
    expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_be_visible()
    expect(send(page)).to_have_count(0)
    page.wait_for_timeout(500)
    if len(posts(t)) != before:
        b.fail("Edit or leaving the confirmation sent a withdrawal")


def second_tab_warns(t):
    other = t.ctx.new_page()
    try:
        other.goto("/")
        trading(other)
        review(other, DESTS[0], "0.0001")
        expect(says(other, f"You already have withdrawal {t.x} of 0.0001 BTC to this address. Send another?")).to_be_visible()
        withdraw(other).get_by_role("button", name="Edit", exact=True).click()
        review(other, DESTS[0], "0.0002")
        expect(says(other, confirmation("0.0002", DESTS[0]))).to_be_visible()
        expect(withdraw(other).get_by_text("You already have withdrawal", exact=False)).to_have_count(0)
        withdraw(other).get_by_role("button", name="Edit", exact=True).click()
    finally:
        other.close()


def states_update(t):
    page = t.page
    mark(page)
    wid, txid = t.x, "d1" * 32
    row = wrow(page, wid)
    expect(row).to_contain_text(f"Withdrawal {wid}: 0.0001 BTC to {DESTS[0]}. Requested: waiting to be sent.")
    expect(row.get_by_role("button", name="Cancel")).to_be_visible()
    driven(t, "prepared", "/internal/v1/prepared", {"id": wid, "attempt": 1, "kind": "send", "tx": "aa", "txid": txid,
                                                     "network_fee": "141", "change": 1, "expiry": None})
    expect(row).to_contain_text("Being sent.")
    expect(row.get_by_role("button", name="Cancel")).to_have_count(0)
    driven(t, "sent", "/internal/v1/sent", {"id": wid, "attempt": 1, "txid": txid})
    expect(row).to_contain_text(f"Sent: transaction {txid}, not yet confirmed.")
    driven(t, "pending attempt", "/internal/v1/pending", {"rail": cd.RAIL, "deposits": [], "attempts": [{"id": wid, "attempt": 1, "confirmations": 1}]})
    expect(row).to_contain_text(f"Sent: transaction {txid}, 1 confirmation.")
    driven(t, "completed", "/internal/v1/completed", {"id": wid, "attempt": 1, "txid": txid, "block": cd.block("d2", 120), "network_fee": "141"})
    expect(row).to_contain_text(f"Completed: transaction {txid}, in block 120.")
    same_page(page, "the withdrawal's states")


def double_click(t):
    page = t.page
    pace(t, 1)
    before, listed_before = len(posts(t)), len(listed(page))
    confirm(page, DESTS[2], "0.0001")
    hold_answer(page)
    send(page).dblclick()
    held_answer(page)
    release_answer(page)
    requested(t, page)
    if len(posts(t)) - before != 1 or len(listed(page)) - listed_before != 1:
        b.fail(f"a double click on Send sent {len(posts(t)) - before} requests and made {len(listed(page)) - listed_before} withdrawals, not one")
    t.w1 = listed(page)[0]["id"]


def failed(t):
    page = t.page
    wid, txid = t.w1, "e1" * 32
    expect(wrow(page, wid)).to_contain_text("Requested: waiting to be sent.")
    held = page.request.get("/v1/balance").json()["btc_held"]
    driven(t, "prepared", "/internal/v1/prepared", {"id": wid, "attempt": 1, "kind": "send", "tx": "aa", "txid": txid,
                                                     "network_fee": "141", "change": 1, "expiry": None})
    driven(t, "sent", "/internal/v1/sent", {"id": wid, "attempt": 1, "txid": txid})
    expect(wrow(page, wid)).to_contain_text(f"Sent: transaction {txid}")
    driven(t, "failed", "/internal/v1/failed", {"id": wid, "network_fee": "0", "proof": [
        {"attempt": 1, "spenders": [{"block": cd.block("e2", 121), "txid": "e3" * 32}]}]})
    expect(wrow(page, wid)).to_contain_text("Failed. The held amount is back in your available balance.")
    if txid in wrow(page, wid).inner_text() or "e3" * 32 in wrow(page, wid).inner_text():
        b.fail("a failed withdrawal names a transaction")
    t.held_after_failed = page.request.get("/v1/balance").json()["btc_held"]
    if t.held_after_failed == held:
        b.fail(f"the failed withdrawal's hold did not return: btc_held stayed {held}")
    expect(page.get_by_label("BTC held for withdrawals")).to_have_text(btc8(t.held_after_failed))


def reversal(t):
    page = t.page
    wid = t.w1
    driven(t, "failure reversal", "/internal/v1/failure_reversed", {"id": wid, "occurrence": 1})
    state = next(w for w in listed(page) if w["id"] == wid)["state"]
    if state != "in_flight":
        b.fail(f"the API reports the reversed withdrawal as {state}")
    expect(wrow(page, wid)).to_contain_text(f"Sent: transaction {'e1' * 32}")
    given = page.request.get("/v1/balance").json()["btc_held"]
    if given == t.held_after_failed:
        b.fail("the failure reversal did not take the hold again")
    expect(page.get_by_label("BTC held for withdrawals")).to_have_text(btc8(given))


def two_attempts(t):
    page = t.page
    pace(t, 1)
    made = direct(page, {"to": DESTS[3], "amount": "0.0001", "client_id": 5201})
    if made.status != 201:
        b.fail(f"the withdrawal for the bump answered {made.status}: {made.text()}")
    wid, first, second = made.json()["id"], "f1" * 32, "f2" * 32
    driven(t, "prepared", "/internal/v1/prepared", {"id": wid, "attempt": 1, "kind": "send", "tx": "aa", "txid": first,
                                                     "network_fee": "141", "change": 1, "expiry": None})
    driven(t, "sent", "/internal/v1/sent", {"id": wid, "attempt": 1, "txid": first})
    driven(t, "bump prepared", "/internal/v1/prepared", {"id": wid, "attempt": 2, "kind": "bump", "tx": "bb", "txid": second,
                                                          "network_fee": "282", "change": 1, "expiry": None})
    driven(t, "bump sent", "/internal/v1/sent", {"id": wid, "attempt": 2, "txid": second})
    expect(wrow(page, wid)).to_contain_text(f"Sent: transaction {second}")
    driven(t, "completed", "/internal/v1/completed", {"id": wid, "attempt": 1, "txid": first, "block": cd.block("f3", 122), "network_fee": "141"})
    attempts = next(w for w in listed(page) if w["id"] == wid)["attempts"]
    landed = [a["txid"] for a in attempts if a.get("block")]
    if landed != [first]:
        b.fail(f"the API's attempts after the first landed: {attempts}")
    expect(wrow(page, wid)).to_contain_text(f"Completed: transaction {first}, in block 122.")
    if second in wrow(page, wid).inner_text():
        b.fail("the completed withdrawal names the attempt that did not land")


def cancels(t):
    page = t.page
    pace(t, 5)
    held = lambda: harness_read(page, "/v1/balance", "balance read").json()["btc_held"]
    confirm(page, DESTS[4], "0.0001")
    taken(t, page, send(page))
    requested(t, page)
    wid = listed(page)[0]["id"]
    before = held()
    b.write(page, wrow(page, wid).get_by_role("button", name="Cancel"))
    expect(funds(page).get_by_text(f"Withdrawal {wid} cancelled.", exact=True)).to_be_visible()
    expect(wrow(page, wid)).to_contain_text("Cancelled: the amount is back in your available balance.")
    if held() == before:
        b.fail("the cancel did not return the hold")
    confirm(page, DESTS[5], "0.0001")
    taken(t, page, send(page))
    requested(t, page)
    lost_id = listed(page)[0]["id"]
    cancel_path = re.compile(rf".*/v1/withdrawals/{lost_id}$")
    outcome = funds(page).get_by_text("Outcome unknown: reading your withdrawals; the cancel is not sent again.", exact=True)
    page.route(cancel_path, lambda route: route.fulfill(status=503, headers=NO_STORE, json={"code": "unavailable", "message": "unavailable"}))
    try:
        b.write(page, wrow(page, lost_id).get_by_role("button", name="Cancel"))
        expect(outcome).to_be_visible()
        state = next(w for w in listed(page) if w["id"] == lost_id)["state"]
        if state != "requested":
            b.fail(f"a cancel answered 503 left the withdrawal {state}, not requested")
        expect(wrow(page, lost_id)).to_contain_text("Requested: waiting to be sent.")
        expect(wrow(page, lost_id).get_by_role("button", name="Cancel")).to_be_visible()
    finally:
        page.unroute(cancel_path)

    fetched = []

    def lose(route):
        fetched.append(route.fetch().status)
        route.abort()

    page.route(cancel_path, lose)
    try:
        b.write(page, wrow(page, lost_id).get_by_role("button", name="Cancel"))
        deadline = time.monotonic() + 30
        while not fetched:
            if time.monotonic() > deadline:
                b.fail("the second cancel never reached the exchange")
            page.wait_for_timeout(50)
        expect(outcome).to_be_visible()
        state = next(w for w in listed(page) if w["id"] == lost_id)["state"]
        if (fetched, state) != ([200], "cancelled"):
            b.fail(f"the lost cancel was answered {fetched} and the withdrawal is {state}, not [200] and cancelled")
        expect(wrow(page, lost_id)).to_contain_text("Cancelled: the amount is back in your available balance.")
    finally:
        page.unroute(cancel_path)
    sent = [r for r in t.run.requests if r.method == "DELETE" and r.url == f"{b.BASE}/v1/withdrawals/{lost_id}"]
    if len(sent) != 2:
        b.fail(f"two cancel presses sent {len(sent)} cancels; an unknown or lost cancel is never sent again by the page")


def held_answer_clear(t):
    page = t.page
    pace(t, 1)
    other = t.ctx.new_page()
    try:
        other.goto("/")
        trading(other)
        before, made = len(posts(t)), len(listed(page))
        confirm(other, DESTS[6], "0.0001")
        confirm(page, DESTS[6], "0.0001")
        hold_answer(page)
        send(page).click()
        held_answer(page)
        mine = intent(page, t.account)
        taken = by_client(page, mine["client_id"])
        if len(taken) != 1:
            b.fail(f"the held send's client_id {mine['client_id']} is listed {len(taken)} times")
        expect(wrow(other, taken[0]["id"])).to_contain_text("Requested: waiting to be sent.")
        send(other).click()
        until_waiting(other)
        release_answer(page)
        requested(t, page)
        expect(says(other, CHANGED)).to_be_visible()
        if len(posts(t)) - before != 1 or len(listed(page)) - made != 1:
            b.fail(f"a held answer cleared by history with a waiting confirmation made {len(posts(t)) - before} requests and "
                   f"{len(listed(page)) - made} withdrawals, not one")
    finally:
        release_answer(page)
        other.close()


def two_at_once(t):
    page = t.page
    pace(t, 1)
    other = t.ctx.new_page()
    holder = t.ctx.new_page()
    try:
        other.goto("/")
        trading(other)
        holder.goto("/app.css")
        before, made = len(posts(t)), len(listed(page))
        confirm(page, DESTS[7], "0.0001")
        confirm(other, DESTS[7], "0.0001")
        holder.evaluate("() => { navigator.locks.request('fbx-withdrawal', () => new Promise((done) => { window.__unlock = done; })); }")
        until_locks(holder, 1, 0)
        send(page).click()
        send(other).click()
        until_locks(holder, 1, 2)
        if len(posts(t)) != before:
            b.fail("a Send went out while another holder had the withdrawal lock")
        holder.evaluate("window.__unlock()")
        until_locks(holder, 0, 0)
        one_of(says(page, REQUESTED), says(other, REQUESTED))
        one_of(says(page, CHANGED), says(other, CHANGED))
        page.wait_for_timeout(500)
        if len(posts(t)) - before != 1 or len(listed(page)) - made != 1:
            b.fail(f"two confirmations released at once made {len(posts(t)) - before} requests and {len(listed(page)) - made} withdrawals, not one")
    finally:
        holder.close()
        other.close()


LOCK_HOLD = "() => { navigator.locks.request('fbx-withdrawal', () => new Promise((done) => { window.__unlock = done; })); }"
HOLD_STORAGE = """
window.__storageHeld = [];
window.addEventListener("storage", (e) => { e.stopImmediatePropagation(); window.__storageHeld.push(e.key); }, true);
"""
GET_FAILS = """
(() => {
  const real = Storage.prototype.getItem;
  window.__realGet = real;
  window.__failGet = true;
  Storage.prototype.getItem = function (k) {
    if (window.__failGet && String(k).startsWith("fbx-withdrawal-")) throw new DOMException("the storage read failed", "SecurityError");
    return real.call(this, k);
  };
})();
"""
UNREADABLE = "This page cannot read its saved withdrawal, so it cannot tell whether one is waiting; reload to try again."
COUNTER_FAILS = """(key) => {
  const real = Storage.prototype.setItem;
  Storage.prototype.setItem = function (k, v) {
    if (k === key) throw new DOMException("the counter write failed", "QuotaExceededError");
    return real.call(this, k, v);
  };
}"""


def waiting_then_undone(t):
    page = t.page
    pace(t, 1)
    holder = t.ctx.new_page()
    try:
        holder.goto("/app.css")
        before = len(posts(t))
        for undo in ("untick", "edit"):
            confirm(page, DESTS[7], "0.0001")
            holder.evaluate(LOCK_HOLD)
            until_locks(holder, 1, 0)
            send(page).click()
            until_locks(holder, 1, 1)
            if undo == "untick":
                withdraw(page).get_by_label(TICK, exact=True).uncheck()
            else:
                withdraw(page).get_by_role("button", name="Edit", exact=True).click()
                expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_be_visible()
            holder.evaluate("window.__unlock()")
            until_locks(holder, 0, 0)
            b.settled(page)
            page.wait_for_timeout(500)
            if len(posts(t)) != before or intent(page, t.account) is not None:
                b.fail(f"a Send waiting for the lock, then {undo}, sent {len(posts(t)) - before} requests and stored {intent(page, t.account)}")
            if undo == "untick":
                expect(send(page)).to_be_disabled()
                withdraw(page).get_by_role("button", name="Edit", exact=True).click()
            expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_be_visible()
    finally:
        holder.close()


def held_history_read(t):
    page = t.page
    pace(t, 2)
    other = t.ctx.new_page()
    other.add_init_script(HOLD_STORAGE)
    held, gate = [], {"open": False}

    def hold(route):
        if route.request.method != "GET" or gate["open"]:
            route.continue_()
            return
        held.append((route, route.fetch()))

    def until_held(n, what):
        deadline = time.monotonic() + 30
        while len(held) < n:
            if time.monotonic() > deadline:
                b.fail(f"the second tab's {what} read of its withdrawals was not held: {len(held)} held")
            other.wait_for_timeout(50)

    try:
        other.goto("/")
        trading(other)
        before, made = len(posts(t)), len(listed(page))
        confirm(page, DESTS[6], "0.0002")
        other.route(WITHDRAWALS, hold)
        until_held(1, "poll")
        b.settled(other)
        withdraw(other).get_by_label(TO_LABEL, exact=True).fill(DESTS[6])
        withdraw(other).get_by_label(AMOUNT_LABEL, exact=True).fill("0.0002")
        withdraw(other).get_by_role("button", name="Review", exact=True).click()
        until_held(2, "Review")
        taken(t, page, send(page))
        requested(t, page)
        if intent(page, t.account) is not None:
            b.fail("the first tab's withdrawal was not cleared")
        gate["open"] = True
        for route, answer in held:
            try:
                route.fulfill(response=answer)
            except Exception:
                pass
        other.unroute(WITHDRAWALS)
        shown = says(other, confirmation("0.0002", DESTS[6]))
        one_of(says(other, CHANGED), shown)
        if shown.count():
            withdraw(other).get_by_label(TICK, exact=True).check()
            send(other).click()
            one_of(says(other, REQUESTED), check_button(other).or_(says(other, CHANGED)))
            b.settled(other)
        expect(send(other)).to_have_count(0)
        sent = len([r for r in posts(t)[before:] if r.frame.page == other])
        if sent or len(listed(page)) - made != 1:
            b.fail(f"a Review whose history read was held while another tab sent and cleared sent {sent} requests from that tab and made "
                   f"{len(listed(page)) - made} withdrawals, not one")
    finally:
        gate["open"] = True
        for route, answer in held:
            try:
                route.fulfill(response=answer)
            except Exception:
                pass
        other.close()


def counter_write_fails(t):
    page = t.page
    pace(t, 3)
    other = t.ctx.new_page()
    counter = f"fbx-withdrawal-gen:{t.account}"
    try:
        other.goto("/")
        trading(other)
        before, made = len(posts(t)), len(listed(page))
        confirm(other, DESTS[5], "0.0002")
        page.evaluate(COUNTER_FAILS, counter)
        confirm(page, DESTS[5], "0.0002")
        b.write(page, send(page))
        b.settled(page)
        stored = intent(page, t.account)
        if stored is None or len(posts(t)) != before:
            b.fail(f"a failed counter write at the store sent {len(posts(t)) - before} requests and kept {stored}")
        page.reload()
        trading(page)
        page.evaluate(COUNTER_FAILS, counter)
        answer = taken(t, page, check_button(page))
        if answer.status not in (200, 201):
            b.fail(f"the Check answered {answer.status}: {answer.text()}")
        deadline = time.monotonic() + 30
        while not by_client(page, stored["client_id"]):
            if time.monotonic() > deadline:
                b.fail("the Check's withdrawal never showed in the history")
            page.wait_for_timeout(100)
        until_locks(page, 0, 0)
        b.settled(page)
        expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_have_count(0)
        b.write(other, send(other))
        one_of(says(other, REQUESTED), check_button(other).or_(says(other, CHANGED)))
        until_locks(other, 0, 0)
        page.wait_for_timeout(500)
        sent = len([r for r in posts(t)[before:] if r.frame.page == other])
        if sent or len(listed(page)) - made != 1:
            b.fail(f"a counter write that failed at the clear let a waiting confirmation through: {sent} requests from it and "
                   f"{len(listed(page)) - made} withdrawals, not one")
    finally:
        other.close()
        page.reload()
        trading(page)
    review_button = withdraw(page).get_by_role("button", name="Review", exact=True)
    done = withdraw(page).get_by_role("button", name="Done", exact=True)
    expect(review_button.or_(done)).to_be_visible(timeout=90_000)
    if done.count():
        done.click()
    expect(review_button).to_be_visible()


def session_switched(t):
    page = t.page
    pace(t, 1)
    other = t.ctx.new_page()
    reads = re.compile(r".*/v1/.*")
    blind = lambda route: route.abort() if route.request.method == "GET" and not route.request.url.endswith("/v1/session") else route.continue_()
    try:
        other.goto("/")
        trading(other)
        before = len(posts(t))
        confirm(page, DESTS[2], "0.0001")
        page.route(reads, blind)
        sign_out(other)
        sign_in_again(other, t.b.creds)
        trading(other)
        if b.session(other)["account"] != t.b.account:
            b.fail("the second tab did not sign in as the other account")
        btc = lambda: {k: v for k, v in other.request.get("/v1/balance").json().items() if k.startswith("btc_")}
        balance, made = btc(), len(listed(other))
        send(page).click()
        expect(page.get_by_role("heading", name="Sign in", exact=True).or_(check_button(page)).or_(says(page, REQUESTED))).to_be_visible()
        until_locks(other, 0, 0)
        page.wait_for_timeout(500)
        kept = [intent(page, t.account), intent(page, t.b.account)]
        after = btc()
        if len(posts(t)) != before or kept != [None, None] or after != balance or len(listed(other)) != made:
            b.fail(f"a Send after another tab switched the session to another account sent {len(posts(t)) - before} requests, stored {kept}, "
                   f"and the other account's balance went from {balance} to {after}")
        b.heading(page, "Sign in")
        expect(page.get_by_text("your session ended; sign in again", exact=True)).to_be_visible()
    finally:
        page.unroute(reads)
        if other.get_by_role("heading", name="Trading", exact=True).count():
            sign_out(other)
        other.close()
        page.reload()
        sign_in_again(page, t.creds)
        trading(page)


def btc_of(page):
    return {k: v for k, v in page.request.get("/v1/balance").json().items() if k.startswith("btc_")}


def session_of(t, cookies):
    names = sorted(c["name"] for c in t.ctx.cookies())
    if names != sorted(c["name"] for c in cookies):
        b.fail(f"the session cookies {names} are not the ones being swapped in {sorted(c['name'] for c in cookies)}")
    t.ctx.add_cookies(cookies)


def switched_mid_send(t, how):
    page = t.page
    pace(t, 2)
    csrf_fail = lambda route: route.fulfill(status=403, content_type="application/json", body=json.dumps({"code": "csrf", "message": "csrf"}))
    own = t.ctx.cookies()
    try:
        before, made_a = len(posts(t)), len(listed(page))
        balance_b, made_b = btc_of(t.b.page), len(listed(t.b.page))
        confirm(page, DESTS[2], "0.0002")
        page.evaluate("window.__holdSendKind('write')")
        send(page).click()
        b.until(page, "window.__sendHeld > 0")
        stored = intent(page, t.account)
        if how == "retry":
            page.route(POST, csrf_fail)
            page.evaluate("(() => { const go = window.__releaseSend; window.__holdSendKind('session'); go(); })()")
            b.until(page, "window.__sendHeld > 0")
            page.unroute(POST)
        session_of(t, t.b.ctx.cookies())
        if b.session(page)["account"] != t.b.account:
            b.fail("the shared session did not switch to the other account")
        if how == "header":
            fresh = b.session(page)["csrf"]
            page.route(POST, lambda route: route.continue_(headers={**route.request.all_headers(), "x-csrf-token": fresh}))
        with page.expect_response(lambda r: r.url.endswith("/v1/session") or r.url == POST) as first:
            page.evaluate("window.__releaseSend()")
        first.value.finished()
        page.unroute(POST)
        expect(page.get_by_role("heading", name="Sign in", exact=True)).to_be_visible()
        until_locks(page, 0, 0)
        sent = [(r.method, json.loads(r.post_data)) for r in posts(t)[before:]]
        answers = [a[2] for a in t.run.answers if a[0] == "POST" and a[1] == POST][-len(sent):] if sent else []
        after_b, now_b = btc_of(t.b.page), len(listed(t.b.page))
        want = [("POST", bound(stored, t.account))]
        if how == "header" and answers != [409]:
            b.fail(f"a withdrawal sent with the other account's session and its own expect_account answered {answers}, not 409 account")
        if sent != want or after_b != balance_b or now_b != made_b:
            b.fail(f"a session switched {how} sent {sent} (want {want}), and the other account's balance went from {balance_b} to {after_b} "
                   f"and its withdrawals from {made_b} to {now_b}")
        expect(page.get_by_text("your session ended; sign in again", exact=True)).to_be_visible()
        if intent(page, t.account) != stored:
            b.fail(f"a session switched {how} changed the intent from {stored} to {intent(page, t.account)}")
        session_of(t, own)
        page.reload()
        trading(page)
        if len(listed(page)) != made_a:
            b.fail(f"a session switched {how} made a withdrawal under the signed-in account")
        expect(check_button(page)).to_be_visible()
        pace(t, 1)
        taken(t, page, check_button(page))
        expect(check_button(page)).to_have_count(0, timeout=90_000)
    finally:
        page.unroute(POST)
        page.evaluate("window.__holdSend = null; window.__releaseSend()")
        t.ctx.add_cookies(own)
        if not page.get_by_role("heading", name="Trading", exact=True).count():
            page.reload()
            trading(page)


def session_switch_mid_send(t):
    for how in ("before the post", "retry", "header"):
        try:
            switched_mid_send(t, how)
        except BaseException as e:
            print(f"WAITED: the session switch {how!r} failed: {type(e).__name__}: {str(e)[:300]}", flush=True)
            b.explain(t.page)
            raise


def lost_intent(t, page, to, amount):
    confirm(page, to, amount)
    lose_before_server(page)
    try:
        b.write(page, send(page))
        expect(says(page, unknown(amount, to))).to_be_visible()
    finally:
        page.unroute(WITHDRAWALS)
    return intent(page, t.account)


def read_withdrawals(page, n):
    for _ in range(n):
        with page.expect_request(lambda r: r.method == "GET" and WITHDRAWALS.match(r.url), timeout=b.WAIT_MS):
            pass


def polled(page):
    for _ in range(2):
        with page.expect_request(lambda r: r.method == "GET" and RAILS_READ.match(r.url), timeout=b.WAIT_MS):
            pass
    page.evaluate("() => navigator.locks.request('fbx-withdrawal', () => true)")


def storage_unreadable(t):
    page = t.page
    pace(t, 2)
    before = len(posts(t))
    stored = lost_intent(t, page, DESTS[3], "0.0001")
    other = t.ctx.new_page()
    try:
        other.add_init_script(GET_FAILS)
        other.goto("/")
        trading(other)
        expect(says(other, UNREADABLE)).to_be_visible()
        read_withdrawals(other, 2)
        region = withdraw(other)
        shown = (region.get_by_role("button").count(), region.get_by_label(TO_LABEL, exact=True).count(), says(other, UNREADABLE).count())
        if shown != (0, 0, 1):
            b.fail(f"a tab that cannot read storage showed {shown} buttons, address fields and unreadable lines, not only the unreadable line")
    finally:
        other.close()
    if intent(page, t.account) != stored or len(posts(t)) != before + 1:
        b.fail(f"a storage read failure changed the intent from {stored} to {intent(page, t.account)} or sent {len(posts(t)) - before - 1} more")
    page.evaluate("() => {" + GET_FAILS + "window.__failGet = false; }")
    try:
        hold_answer(page)
        with page.expect_response(lambda r: r.url == POST and r.request.method == "POST") as answer:
            b.write(page, check_button(page))
        held_answer(page)
        page.evaluate("window.__failGet = true")
        release_answer(page)
        expect(says(page, UNREADABLE)).to_be_visible()
        polled(page)
        if raw_intent(page, t.account) != stored:
            b.fail(f"a clear whose storage read failed removed the intent {stored}")
        if withdraw(page).get_by_role("button").count():
            b.fail("a clear whose storage read failed opened the form or Check")
    finally:
        page.evaluate("window.__failGet = false")
        release_answer(page)
    got = answer.value
    resumed = got.status == 503 and (got.json() or {}).get("code") == "resuming"
    if got.status not in (200, 201) and not resumed:
        b.fail(f"the held Check answered {got.status}: {got.text()}")
    page.reload()
    trading(page)
    if resumed:
        t.resuming += 1
        expect(check_button(page)).to_be_visible()
        pace(t, 1)
        taken(t, page, check_button(page))
    expect(withdraw(page).get_by_role("button", name="Review", exact=True).or_(withdraw(page).get_by_role("button", name="Done", exact=True))).to_be_visible(timeout=90_000)
    if intent(page, t.account) is not None or len(by_client(page, stored["client_id"])) != 1:
        b.fail(f"after the storage read came back the intent {stored} was not resolved to one withdrawal")


def other_history_same_id(t):
    page = t.page
    pace(t, 1)
    stored = lost_intent(t, page, DESTS[4], "0.0001")
    theirs = types.SimpleNamespace(ctx=t.b.ctx, page=t.b.page)
    pace(theirs, 2)
    made = direct(t.b.page, {"to": DESTS[5], "amount": "0.0001", "client_id": stored["client_id"]})
    if made.status != 201:
        b.fail(f"the other account's withdrawal with the same client_id answered {made.status}: {made.text()}")
    own = t.ctx.cookies()
    mine = t.browser.new_context(base_url=b.BASE, storage_state={"cookies": own, "origins": []})
    deposit_reads = re.compile(r".*/v1/deposit(s|-address)\?.*")
    seen = []
    watch = lambda r: seen.append(r) if r.request.method == "GET" and WITHDRAWALS.match(r.url) else None
    page.on("response", watch)
    try:
        page.route(deposit_reads, lambda route: route.fulfill(response=mine.request.get(route.request.url)))
        session_of(t, t.b.ctx.cookies())
        deadline = time.monotonic() + 30
        while not any(r.status == 200 and (v := r.json()).get("account") == t.b.account
                      and any(w.get("client_id") == stored["client_id"] for w in v.get("withdrawals", [])) for r in seen):
            if time.monotonic() > deadline:
                b.fail(f"the page read no withdrawals history of the other account with client_id {stored['client_id']}: "
                       f"{[r.status for r in seen]}")
            page.wait_for_timeout(50)
        expect(page.get_by_role("heading", name="Sign in", exact=True)).to_be_visible()
        if intent(page, t.account) != stored:
            b.fail(f"another account's history with client_id {stored['client_id']} changed the intent to {intent(page, t.account)}")
    finally:
        page.unroute(deposit_reads)
        mine.close()
        page.remove_listener("response", watch)
        t.ctx.add_cookies(own)
        back = direct_cancel(t.b.page, made.json()["id"])
        if back.status != 200:
            b.fail(f"cancelling the other account's withdrawal answered {back.status}: {back.text()}")
    page.reload()
    trading(page)
    expect(says(page, unknown("0.0001", DESTS[4]))).to_be_visible()
    pace(t, 1)
    taken(t, page, check_button(page))
    expect(check_button(page)).to_have_count(0, timeout=90_000)
    if len(by_client(page, stored["client_id"])) != 1:
        b.fail(f"Check after the other account's history did not make one withdrawal for {stored['client_id']}")


def check_waits(t):
    page = t.page
    pace(t, 2)
    other = t.ctx.new_page()
    try:
        other.goto("/")
        trading(other)
        before = len(posts(t))
        confirm(page, DESTS[0], "0.0003")
        hold_answer(page)
        send(page).click()
        held_answer(page)
        expect(check_button(other)).to_be_visible()
        expect(says(other, unknown("0.0003", DESTS[0]))).to_be_visible()
        check_button(other).click()
        until_waiting(other)
        if len(posts(t)) - before != 1:
            b.fail("a Check in another tab was sent while the original send held the lock")
        release_answer(page)
        requested(t, page)
        expect(says(other, NOTHING).or_(says(other, REQUESTED))).to_be_visible()
        until_locks(other, 0, 0)
        if len(posts(t)) - before != 1:
            b.fail(f"the original send and a waiting Check sent {len(posts(t)) - before} requests, not one")
    finally:
        release_answer(page)
        other.close()


def resuming(t):
    page = t.page
    pace(t, 2)
    made = len(listed(page))
    state = {"answered": 0}

    def resume(route):
        if route.request.method != "POST" or state["answered"]:
            route.continue_()
            return
        state["answered"] += 1
        route.fulfill(status=503, headers=NO_STORE, json={"code": "resuming", "message": "journaling the scheduled times missed while down"})

    page.route(WITHDRAWALS, resume)
    try:
        confirm(page, DESTS[1], "0.0002")
        b.write(page, send(page))
        expect(says(page, unknown("0.0002", DESTS[1]))).to_be_visible()
        expect(check_button(page)).to_be_visible()
        if intent(page, t.account) is None:
            b.fail("503 resuming cleared the intent")
    finally:
        page.unroute(WITHDRAWALS)
    stored = intent(page, t.account)
    taken(t, page, check_button(page))
    requested(t, page)
    bodies = [json.loads(r.post_data) for r in posts(t)[-2:]]
    if bodies != [bound(stored, t.account)] * 2 or len(by_client(page, stored["client_id"])) != 1 or len(listed(page)) - made != 1:
        b.fail(f"Check after 503 resuming sent {bodies} for the intent {stored}")
    expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_be_visible()


def frozen_and_clock(t):
    page = t.page
    pace(t, 3)
    made = len(listed(page))
    answers = [(403, "frozen"), (503, "clock")]

    def refuse(route):
        if route.request.method != "POST" or not answers:
            route.continue_()
            return
        status, code = answers.pop(0)
        route.fulfill(status=status, headers=NO_STORE, json={"code": code, "message": code})

    page.route(WITHDRAWALS, refuse)
    try:
        confirm(page, DESTS[2], "0.0002")
        b.write(page, send(page))
        expect(says(page, WORDS["frozen"])).to_be_visible()
        if intent(page, t.account) is not None:
            b.fail("403 frozen to the first send kept the intent")
        confirm(page, DESTS[2], "0.0002")
        b.write(page, send(page))
        expect(says(page, WORDS["clock"])).to_be_visible()
        expect(check_button(page)).to_be_visible()
        if intent(page, t.account) is None:
            b.fail("503 clock cleared the intent")
    finally:
        page.unroute(WITHDRAWALS)
    taken(t, page, check_button(page))
    requested(t, page)
    if len(listed(page)) - made != 1:
        b.fail("frozen then clock then Check did not make exactly one withdrawal")


def no_review_while_unresolved(t):
    page = t.page
    pace(t, 2)
    made = len(listed(page))
    lost = lose_before_server(page)
    try:
        confirm(page, DESTS[3], "0.0002")
        b.write(page, send(page))
        expect(says(page, unknown("0.0002", DESTS[3]))).to_be_visible()
    finally:
        page.unroute(WITHDRAWALS)
    if len(lost) != 1:
        b.fail(f"{len(lost)} sends were lost, not one")
    for tab in (page, None):
        if tab is None:
            page.reload()
            trading(page)
        expect(check_button(page)).to_be_visible()
        expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_have_count(0)
        expect(withdraw(page).get_by_label(TO_LABEL, exact=True)).to_have_count(0)
    taken(t, page, check_button(page))
    requested(t, page)
    expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_be_visible()
    if len(listed(page)) - made != 1:
        b.fail("the lost send and its Check did not make exactly one withdrawal")


def reload_mid_send(t):
    page = t.page
    pace(t, 2)
    made, before = len(listed(page)), len(posts(t))
    confirm(page, DESTS[4], "0.0002")
    hold_answer(page)
    b.write(page, send(page))
    held_answer(page)
    stored = intent(page, t.account)
    page.route(WITHDRAWALS, lambda route: route.abort() if route.request.method == "GET" else route.continue_())
    try:
        page.reload()
        trading(page)
        expect(says(page, unknown("0.0002", DESTS[4]))).to_be_visible()
        if intent(page, t.account) != stored:
            b.fail("the intent changed across the reload")
        answer = taken(t, page, check_button(page))
        if answer.status not in (200, 201):
            b.fail(f"Check after the reload answered {answer.status}: {answer.text()}")
        checked = answer.json().get("id")
    finally:
        page.unroute(WITHDRAWALS)
    requested(t, page, 90)
    bodies = [json.loads(r.post_data) for r in posts(t)[before:]]
    found = by_client(page, stored["client_id"])
    if bodies != [bound(stored, t.account)] * 2 or [w["id"] for w in found] != [checked] or len(listed(page)) - made != 1:
        b.fail(f"a reload mid-send then Check sent {bodies}, got id {checked} and made {len(listed(page)) - made} withdrawals: {found}")


def insufficient(t):
    page = t.page
    pace(t, 3)
    before = len(posts(t))
    confirm(page, DESTS[5], "0.0005")
    available = int(page.request.get("/v1/balance").json()["btc_available"])
    spend = available - 20000
    outside = direct(page, {"to": DESTS[6], "amount": b.btc(spend), "client_id": 5301})
    if outside.status != 201:
        b.fail(f"the spend outside the page answered {outside.status}: {outside.text()}")
    try:
        b.write(page, send(page))
        expect(says(page, WORDS["insufficient"])).to_be_visible()
        expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_be_visible()
        if intent(page, t.account) is not None:
            b.fail("409 insufficient to the first send kept the intent")
        if len(posts(t)) - before != 1:
            b.fail("the refused send was sent more than once")
    finally:
        back = direct_cancel(page, outside.json()["id"])
        if back.status != 200:
            b.fail(f"cancelling the outside spend answered {back.status}: {back.text()}")


def abandoned_check_429(t):
    ctx, page, creds, account = other_account(t, BOUND_B, 50000, "b0", 210)
    t.b = types.SimpleNamespace(ctx=ctx, page=page, creds=creds, account=account)
    confirm(page, DESTS[0], "0.0001")
    lost = lose_before_server(page)
    try:
        b.write(page, send(page))
        expect(says(page, unknown("0.0001", DESTS[0]))).to_be_visible()
    finally:
        page.unroute(WITHDRAWALS)
    stored = intent(page, account)
    if len(lost) != 1 or stored is None:
        b.fail(f"the abandoned send: {len(lost)} lost, intent {stored}")
    burst_to_rate(page)
    with page.expect_response(lambda r: r.url == POST and r.request.method == "POST") as answer:
        b.write(page, check_button(page))
    if answer.value.status != 429:
        b.fail(f"the Check answered {answer.value.status}, not 429")
    expect(says(page, WORDS["rate"])).to_be_visible()
    expect(check_button(page)).to_be_visible()
    if intent(page, account) != stored or listed(page):
        b.fail("a Check refused with 429 changed the intent or made a withdrawal")


def sign_out_clears(t):
    page = t.page
    pace(t, 1)
    lost = lose_before_server(page)
    try:
        confirm(page, DESTS[7], "0.0002")
        b.write(page, send(page))
        expect(says(page, unknown("0.0002", DESTS[7]))).to_be_visible()
    finally:
        page.unroute(WITHDRAWALS)
    t.kept = intent(page, t.account)
    if len(lost) != 1 or t.kept is None:
        b.fail("the send was not lost with its intent kept")
    sign_out(page)
    expect(funds(page)).to_have_count(0)
    expect(page.get_by_text(WITHDRAW)).to_have_count(0)
    if intent(page, t.account) != t.kept:
        b.fail("sign-out dropped the unresolved intent")


def only_its_account(t):
    page = t.page
    pace(t, 1)
    sign_in_again(page, t.b.creds)
    expect(withdraw(page).get_by_role("button", name="Review", exact=True)).to_be_visible()
    expect(check_button(page)).to_have_count(0)
    expect(says(page, unknown("0.0002", DESTS[7]))).to_have_count(0)
    sign_out(page)
    sign_in_again(page, t.creds)
    expect(says(page, unknown("0.0002", DESTS[7]))).to_be_visible()
    expect(check_button(page)).to_be_visible()
    made = len(listed(page))
    taken(t, page, check_button(page))
    requested(t, page)
    if len(by_client(page, t.kept["client_id"])) != 1 or len(listed(page)) - made != 1:
        b.fail("the kept intent's Check did not make exactly one withdrawal")


def sign_out_held(t):
    page = t.page
    pace(t, 2)
    other = t.ctx.new_page()
    try:
        other.goto("/")
        trading(other)
        made, before = len(listed(page)), len(posts(t))
        confirm(page, DESTS[1], "0.0003")
        blind = lambda route: route.abort() if route.request.method == "GET" else route.continue_()
        page.route(WITHDRAWALS, blind)
        other.route(WITHDRAWALS, blind)
        try:
            hold_answer(page)
            send(page).click()
            held_answer(page)
            stored = intent(page, t.account)
            sign_out(page)
            page.unroute(WITHDRAWALS)
            until_locks(other, 0, 0)
            b.heading(other, "Sign in")
            sign_in_again(other, t.creds)
            expect(says(other, unknown("0.0003", DESTS[1]))).to_be_visible()
            answer = taken(t, other, check_button(other))
        finally:
            page.unroute(WITHDRAWALS)
            other.unroute(WITHDRAWALS)
        found = by_client(other, stored["client_id"])
        if answer.status not in (200, 201) or answer.json().get("id") != (found[0]["id"] if len(found) == 1 else None):
            b.fail(f"Check after sign-out answered {answer.status} {answer.text()}, not the one withdrawal {found}")
        bodies = [json.loads(r.post_data) for r in posts(t)[before:]]
        if bodies != [bound(stored, t.account)] * 2 or len(listed(other)) - made != 1:
            b.fail(f"sign-out with a held answer then Check sent {bodies} and made {len(listed(other)) - made} withdrawals")
        requested(t, other, 90)
        release_answer(page)
    finally:
        release_answer(page)
        other.close()
    page.reload()
    trading(page)


def no_locks(t):
    ctx = t.browser.new_context(base_url=b.BASE, storage_state=t.ctx.storage_state())
    try:
        ctx.add_init_script(NO_LOCKS_SCRIPT)
        page = ctx.new_page()
        page.set_default_timeout(b.WAIT_MS)
        sent = []
        page.on("request", lambda r: sent.append(r.url) if r.method == "POST" else None)
        page.goto("/")
        trading(page)
        expect(withdraw(page).get_by_role("heading", name=WITHDRAW, exact=True)).to_be_visible()
        expect(says(page, NO_LOCKS)).to_be_visible()
        expect(withdraw(page).get_by_label(TO_LABEL, exact=True)).to_have_count(0)
        expect(withdraw(page).get_by_role("button")).to_have_count(0)
        if sent:
            b.fail(f"a page without Web Locks sent {sent}")
    finally:
        ctx.close()


def hostile(t):
    script = b.SCRIPT
    pace(t, 1)
    page = t.ctx.new_page()
    try:
        def rails(route):
            route.fulfill(status=200, headers=NO_STORE, json={"rails": [
                {"asset": "BTC", "network": cd.NETWORK, "minimum": "0.0001", "account_day_limit": "0.1", "exchange_day_limit": "1"},
                {"asset": script, "network": script + '"', "minimum": "1", "account_day_limit": None, "exchange_day_limit": None}]})

        def address(route):
            route.fulfill(status=200, headers=NO_STORE, json={"state": "ready", "address": script, "account": t.account})

        def deposits_list(route):
            route.fulfill(status=200, headers=NO_STORE, json={"account": t.account, "pending": [], "pending_more": False, "next": None, "deposits": [
                {"state": "suspense", "reason": script, "amount": "0.00005", "asset": "BTC", "txid": script, "block": None}]})

        def withdrawals(route):
            if route.request.method != "GET":
                route.fulfill(status=409, headers=NO_STORE, json={"code": script, "message": script})
                return
            route.fulfill(status=200, headers=NO_STORE, json={"account": t.account, "next": None, "withdrawals": [
                {"id": 9001, "client_id": 1, "amount": "0.0001", "asset": "BTC", "network": cd.NETWORK, "to": script, "fee": "0",
                 "state": "in_flight", "attempts": [{"attempt": 1, "txid": script, "confirmations": None, "block": None}]},
                {"id": "../../v1/orders", "client_id": 2, "amount": script, "asset": "BTC", "network": cd.NETWORK, "to": script,
                 "fee": "0", "state": "requested", "attempts": []},
                {"id": 9002, "client_id": 3, "amount": "0.0001", "asset": "BTC", "network": cd.NETWORK, "to": DESTS[0], "fee": "0",
                 "state": script, "attempts": []}]})

        page.route(RAILS_READ, rails)
        page.route(re.compile(r".*/v1/deposit-address\?.*"), address)
        page.route(DEPOSITS_READ, deposits_list)
        page.route(WITHDRAWALS, withdrawals)
        page.goto("/")
        trading(page)
        region = funds(page)
        expect(region.get_by_text(f'{script} on {script}" is not supported on this page.', exact=True)).to_be_visible()
        expect(region.get_by_label("Your deposit address", exact=True)).to_have_text(script)
        expect(deposits(page).first).to_contain_text(f"not credited ({script}).")
        expect(deposits(page).first).to_contain_text(f"Transaction {script}")
        expect(wrow(page, 9001)).to_contain_text(f"to {script}. Sent: transaction {script}, not yet confirmed.")
        expect(wrow(page, 9002)).to_contain_text(f"{script}.")
        expect(wrows(page).filter(has_text="../")).to_have_count(0)
        confirm(page, DESTS[0], "0.0001")
        b.write(page, send(page))
        expect(says(page, "The exchange refused this request.")).to_be_visible()
        if withdraw(page).get_by_text(script).count():
            b.fail("a refusal code carrying markup was shown as the code")
        shape = region.evaluate("""(root) => {
          const bad = [...root.querySelectorAll('*')].filter((n) => [...n.attributes].some((a) => /^on/i.test(a.name) || a.name === 'href' || a.name === 'src'));
          const svg = [...root.querySelectorAll('svg *')].every((n) => n.tagName === 'rect');
          const rows = [...root.querySelectorAll('#withdrawals li *, #deposits li *')].every((n) => ['SPAN', 'BUTTON'].includes(n.tagName));
          return [bad.length, svg, rows, root.querySelectorAll('img, script, iframe, a').length];
        }""")
        if shape != [0, True, True, 0] or page.evaluate("window.__pwned") is not None:
            b.fail(f"hostile values made elements or ran: {shape}")
    finally:
        page.close()


def limit_and_rate_and_paused(t):
    ctx, page, creds, account = other_account(t, BOUND_C, 50000, "c0", 220)
    try:
        limits(t, "limits-change-3.json")
        expect(funds(page).get_by_label("Withdrawal limits")).to_have_text(limits_line("0.0003"))
        confirm(page, DESTS[1], "0.0003")
        taken(t, page, send(page))
        requested(t, page)
        wid = listed(page)[0]["id"]
        b.write(page, wrow(page, wid).get_by_role("button", name="Cancel"))
        expect(wrow(page, wid)).to_contain_text("Cancelled")
        confirm(page, DESTS[1], "0.0001")
        b.write(page, send(page))
        expect(says(page, WORDS["limit"])).to_be_visible()
        if intent(page, account) is not None:
            b.fail("409 limit to the first send kept the intent")
        limits(t, "limits-change-4.json")
        expect(funds(page).get_by_label("Withdrawal limits")).to_have_text(limits_line("0.1"))
        confirm(page, DESTS[1], "0.0001")
        burst_to_rate(page)
        b.write(page, send(page))
        expect(says(page, WORDS["rate"])).to_be_visible()
        expect(check_button(page)).to_be_visible()
        if intent(page, account) is None:
            b.fail("429 rate to the first send cleared the intent")
    finally:
        ctx.close()
    status, cut = t.driver.fenced("/internal/v1/cut", {"asset": "BTC"})
    if status != 200:
        b.fail(f"the custody cut answered {status}: {cut}")
    heights = [{"block": cd.block("c1", 230), "rail": rail} for rail in ("BTC/bitcoin-regtest", cd.RAIL)]
    driven(t, "reconcile shortage", "/internal/v1/reconcile", {"asset": "BTC", "cut": {"gen": cut["cut"]["generation"], "seq": cut["cut"]["seq"]},
                                                               "heights": heights, "holdings": "0", "final_unjournaled_in": [],
                                                               "final_unjournaled_out": [], "foreign": []})
    page = t.page
    pace(t, 1)
    confirm(page, DESTS[2], "0.0001")
    b.write(page, send(page))
    expect(says(page, WORDS["paused"])).to_be_visible()
    expect(check_button(page)).to_be_visible()
    if intent(page, t.account) is None:
        b.fail("503 paused cleared the intent")


READ_FLOOD = """(ms) => new Promise((drained) => {
  const end = Date.now() + ms;
  const tick = setInterval(() => {
    if (Date.now() > end) {
      clearInterval(tick);
      return drained({ message: "no 429 within the burst" });
    }
    fetch("/v1/balance", { credentials: "same-origin", cache: "no-store" }).then(async (r) => {
      if (r.status === 429) drained(await r.json());
    }, () => {});
  }, 20);
})"""
READ_FLOOD_MS = 2000


def claim_after_a_read_burst(t):
    pace(t, 1)
    holder = t.ctx.new_page()
    try:
        holder.goto("/app.css")
        refused = holder.evaluate(READ_FLOOD, READ_FLOOD_MS)
        if refused.get("message") != "over 20 requests a second":
            b.fail(f"the read burst met another refusal than the account's 20 a second limiter: {refused}")
        got = pace(t, 1)
    finally:
        holder.close()
    if got is None or (got.status, (got.json() or {}).get("code")) != (409, "faucet_empty"):
        b.fail(f"the set-up claim after the read burst answered {None if got is None else (got.status, got.text())}, not 409 faucet_empty")


def tab_after_a_read_burst(t):
    holder = t.ctx.new_page()
    tab = t.ctx.new_page()
    tab.set_default_timeout(b.WAIT_MS)
    seen = []
    tab.on("response", lambda r: seen.append((r.request.method, r.url.removeprefix(b.BASE), r.status)) if "/v1/" in r.url else None)
    try:
        holder.goto("/app.css")
        refused = holder.evaluate(READ_FLOOD, READ_FLOOD_MS)
        if refused.get("message") != "over 20 requests a second":
            b.fail(f"the read burst met another refusal than the account's 20 a second limiter: {refused}")
        holder.close()
        with tab.expect_response(lambda r: r.request.method == "GET" and WITHDRAWALS.match(r.url)):
            tab.goto("/")
        trading(tab)
        start = list(seen)
    finally:
        if not holder.is_closed():
            holder.close()
        tab.close()
    if any(status == 429 for _, _, status in start):
        b.fail(f"the tab opened after the read burst met the account's limiter during its start: {start}")
    if len(start) > PAGE_LOAD:
        b.fail(f"a page start sent {len(start)} /v1 reads, more than the {PAGE_LOAD} the harness makes room for: {start}")


START_READS = ["/v1/session", "/v1/markets", "/v1/balance", "/v1/orders/open", "/v1/history", "/v1/keys", "/v1/rails",
               "/v1/deposit-address", "/v1/deposits", "/v1/withdrawals"]
FIRST_BACKOFF_S = 2


def start_read_refused(t, path):
    read = re.compile(re.escape(b.BASE + path) + r"(\?.*)?$")
    seen = []

    def refuse_once(route):
        if route.request.method == "GET" and not seen:
            seen.append((time.monotonic(), 429))
            route.fulfill(status=429, headers=NO_STORE, json={"code": "rate", "message": "over 20 requests a second"})
        else:
            route.continue_()

    tab = t.ctx.new_page()
    tab.set_default_timeout(b.WAIT_MS)
    tab.on("response", lambda r: seen.append((time.monotonic(), r.status))
           if seen and r.status != 429 and r.request.method == "GET" and read.match(r.url) else None)
    tab.route(read, refuse_once)
    try:
        tab.goto("/")
        trading(tab)
        deadline = time.monotonic() + b.WAIT_MS / 1000
        while not any(status == 200 for _, status in seen[1:]):
            if time.monotonic() > deadline:
                b.fail(f"after a 429 on its start read {path} the page did not read it again within {b.WAIT_MS // 1000} s: {seen}")
            tab.wait_for_timeout(100)
        gap = seen[1][0] - seen[0][0]
        if gap < FIRST_BACKOFF_S - 0.1:
            b.fail(f"after a 429 on its start read {path} the page read it again {gap:.2f} s later, not after backing off {FIRST_BACKOFF_S} s")
        expect(b.status_line(tab)).not_to_contain_text("too many requests")
        expect(tab.locator("#connection")).not_to_contain_text("too many requests")
    finally:
        tab.close()


def start_reads_refused(t):
    for path in START_READS:
        start_read_refused(t, path)


SESSION_READ = re.compile(re.escape(b.BASE) + r"/v1/session$")
KEYS_READ = re.compile(re.escape(b.BASE) + r"/v1/keys$")
REFUSED = {"code": "rate", "message": "over 20 requests a second"}
KEYS_CLICKS = 3
KEYS_RETRIES = 3


def retry_after_switch(t):
    ctx = t.browser.new_context(base_url=b.BASE)
    try:
        page = ctx.new_page()
        page.set_default_timeout(b.WAIT_MS)
        page.goto("/")
        sign_in_again(page, t.creds)
        state = {"off_chain": False, "refused": None}
        sessions = []
        page.on("request", lambda r: sessions.append(time.monotonic()) if r.method == "GET" and SESSION_READ.match(r.url) else None)

        def off_chain(route):
            if route.request.method == "GET" and not state["off_chain"]:
                state["off_chain"] = True
                route.fulfill(status=409, headers=NO_STORE, json={"code": "off_chain", "message": "that position is not on the active chain"})
            else:
                route.continue_()

        def refuse(route):
            if route.request.method == "GET" and state["off_chain"]:
                state["refused"] = state["refused"] or time.monotonic()
                route.fulfill(status=429, headers=NO_STORE, json=REFUSED)
            else:
                route.continue_()

        page.route(SESSION_READ, refuse)
        page.route(b.HISTORY, off_chain)
        deadline = time.monotonic() + b.WAIT_MS / 1000
        while state["refused"] is None:
            if time.monotonic() > deadline:
                b.fail("after an off_chain history answer the page sent no session read to refuse")
            page.wait_for_timeout(50)
        expect(b.status_line(page)).to_have_text("too many requests; wait a moment")
        page.get_by_role("button", name="Sign out").click()
        b.heading(page, "Sign in")
        page.unroute(SESSION_READ)
        page.unroute(b.HISTORY)
        mark = len(sessions)
        sign_in_again(page, t.b.creds)
        expect(funds(page).get_by_label("Your deposit address", exact=True)).to_have_text(BOUND_B)
        expect(page.get_by_label("BTC available")).not_to_have_text("…")
        expect(b.status_line(page)).not_to_contain_text("too many requests")
        expect(b.status_line(page)).not_to_contain_text("records were recovered")
        quiet = state["refused"] + 2 * FIRST_BACKOFF_S
        while time.monotonic() < quiet:
            page.wait_for_timeout(100)
        expect(funds(page).get_by_label("Your deposit address", exact=True)).to_have_text(BOUND_B)
        if len(sessions) - mark != 1:
            b.fail(f"after sign-out and sign-in as another account the page sent {len(sessions) - mark} session reads, not only the new "
                   f"session's one: the old start read's retry went out under the new session")
    finally:
        ctx.close()


def keys_retries_kept_to_one(t):
    tab = t.ctx.new_page()
    tab.set_default_timeout(b.WAIT_MS)
    reads = []
    tab.on("request", lambda r: reads.append(time.monotonic()) if r.method == "GET" and KEYS_READ.match(r.url) else None)
    tab.route(KEYS_READ, lambda route: route.fulfill(status=429, headers=NO_STORE, json=REFUSED))
    try:
        tab.goto("/")
        trading(tab)
        b.show(tab, "Account")
        refresh = tab.get_by_role("button", name="Refresh keys")
        for _ in range(KEYS_CLICKS):
            with tab.expect_response(lambda r: r.request.method == "GET" and KEYS_READ.match(r.url)):
                with tab.expect_response(lambda r: r.request.method == "GET" and r.url.endswith("/v1/balance") and r.status == 200):
                    pass
                refresh.click()
        clicked = len(reads)
        deadline = time.monotonic() + b.WAIT_MS / 1000
        while len(reads) < clicked + KEYS_RETRIES:
            if time.monotonic() > deadline:
                b.fail(f"under sustained 429 the keys read was retried {len(reads) - clicked} times in {b.WAIT_MS // 1000} s")
            tab.wait_for_timeout(100)
        retries = reads[clicked - 1:clicked + KEYS_RETRIES]
        gaps = [round(later - earlier, 2) for earlier, later in zip(retries, retries[1:])]
        if min(gaps) < FIRST_BACKOFF_S - 0.1:
            b.fail(f"after {KEYS_CLICKS} Refresh keys clicks under sustained 429 the keys reads came {gaps} s apart: more than one retry "
                   f"was pending, not one backing off at least {FIRST_BACKOFF_S} s a step")
    finally:
        tab.unroute(KEYS_READ)
        tab.close()


BALANCE_READ = re.compile(r".*/v1/balance$")
BALANCE_FAIL = re.compile(r"^Balances last updated \d\d:\d\d:\d\d UTC; not current\.$")


def balance_stale(t):
    page = t.page
    line = page.get_by_label("Balance freshness", exact=True)
    expect(line).to_have_text("")
    page.route(BALANCE_READ, lambda route: route.abort())
    try:
        start = reads(t, DEPOSITS_READ)
        expect(line).to_have_text(BALANCE_FAIL)
        deadline = time.monotonic() + 30
        while reads(t, DEPOSITS_READ) < start + 2:
            if time.monotonic() > deadline:
                b.fail("the funds reads stopped while balance reads failed")
            page.wait_for_timeout(100)
        expect(funds(page).get_by_label("Funds freshness")).to_have_text("")
        expect(line).to_have_text(BALANCE_FAIL)
    finally:
        with page.expect_response(lambda r: r.url == b.BASE + "/v1/balance" and r.status == 200):
            page.unroute(BALANCE_READ)
    expect(line).to_have_text("")


def rails_aborted(t):
    page = t.page
    line = funds(page).get_by_label("Withdrawal limits")
    expect(line).to_have_text(limits_line("0.0004"))
    page.route(RAILS_READ, lambda route: route.abort())
    try:
        expect(line).to_have_text(re.compile(r"Your BTC limit is 0\.0004 a day .* \(not current\)$"))
    finally:
        page.unroute(RAILS_READ)
    expect(line).to_have_text(limits_line("0.0004"), timeout=90_000)


LATER_FAILS = """(mode) => {
  const real = Storage.prototype.getItem;
  const realSet = Storage.prototype.setItem;
  const realFetch = window.fetch;
  const fail = () => new DOMException("the storage read failed", "SecurityError");
  window.__failGet = false;
  window.__intentReads = null;
  Storage.prototype.getItem = function (k) {
    const key = String(k);
    if (window.__failGet && key.startsWith("fbx-withdrawal-")) throw fail();
    if (window.__intentReads !== null && key.startsWith("fbx-withdrawal-intent:")) {
      if (window.__intentReads === 0) {
        window.__failGet = true;
        throw fail();
      }
      window.__intentReads -= 1;
    }
    return real.call(this, k);
  };
  if (mode === "send") {
    Storage.prototype.setItem = function (k, v) {
      const out = realSet.call(this, k, v);
      if (String(k).startsWith("fbx-withdrawal-intent:")) window.__failGet = true;
      return out;
    };
  }
  if (mode === "check") {
    window.fetch = async (...args) => {
      const answer = await realFetch(...args);
      if (!String(args[0]).includes("/v1/session")) return answer;
      const read = answer.text.bind(answer);
      answer.text = async () => {
        const text = await read();
        window.__intentReads = 1;
        return text;
      };
      return answer;
    };
  }
}"""
GEN_FAILS = """(() => {
  const real = Storage.prototype.getItem;
  window.__failGen = true;
  Storage.prototype.getItem = function (k) {
    if (window.__failGen && String(k).startsWith("fbx-withdrawal-gen:")) throw new DOMException("the counter read failed", "SecurityError");
    return real.call(this, k);
  };
})()"""
OLDER_HOLD = """(() => {
  const realFetch = window.fetch;
  window.__olderHeld = 0;
  window.__olderGate = new Promise((done) => { window.__releaseOlder = done; });
  window.fetch = async (...args) => {
    if (String(args[0]).includes("/v1/withdrawals?") && String(args[0]).includes("before=")) {
      window.__olderHeld += 1;
      await window.__olderGate;
    }
    return realFetch(...args);
  };
})()"""


def sends_nothing_after(t, other, before, what):
    expect(says(other, UNREADABLE)).to_be_visible()
    until_locks(t.page, 0, 0)
    if len(posts(t)) != before:
        b.fail(f"a storage read that failed after the first one at {what} sent {len(posts(t)) - before} requests")
    region = withdraw(other)
    if region.get_by_role("button").count() or region.get_by_label(TO_LABEL, exact=True).count():
        b.fail(f"a storage read that failed after the first one at {what} left buttons or the form")


def resolve_kept(t, to, amount):
    page = t.page
    page.reload()
    trading(page)
    expect(says(page, unknown(amount, to))).to_be_visible()
    stored = intent(page, t.account)
    pace(t, 1)
    taken(t, page, check_button(page))
    expect(check_button(page)).to_have_count(0, timeout=90_000)
    if len(by_client(page, stored["client_id"])) != 1:
        b.fail(f"the kept intent {stored} did not resolve to one withdrawal")


def later_read_fails(t):
    page = t.page
    pace(t, 3)
    other = t.ctx.new_page()
    try:
        other.goto("/")
        trading(other)
        confirm(other, DESTS[6], "0.0001")
        before = len(posts(t))
        other.evaluate(LATER_FAILS, "send")
        send(other).click()
        sends_nothing_after(t, other, before, "Send")
        if intent(page, t.account) is None:
            b.fail("the Send stored no intent before its render read failed")
    finally:
        other.close()
    resolve_kept(t, DESTS[6], "0.0001")
    stored = lost_intent(t, page, DESTS[7], "0.0001")
    other = t.ctx.new_page()
    try:
        other.goto("/")
        trading(other)
        expect(says(other, unknown("0.0001", DESTS[7]))).to_be_visible()
        before = len(posts(t))
        other.evaluate(LATER_FAILS, "check")
        b.write(other, check_button(other))
        sends_nothing_after(t, other, before, "Check")
        if intent(page, t.account) != stored:
            b.fail(f"a Check whose render read failed changed the intent from {stored} to {intent(page, t.account)}")
    finally:
        other.close()
    resolve_kept(t, DESTS[7], "0.0001")


def counter_unreadable(t):
    page = t.page
    pace(t, 2)
    if intent(page, t.account) is not None:
        b.fail("the counter check needs no stored intent at its start")
    other = t.ctx.new_page()
    try:
        other.add_init_script(GEN_FAILS)
        other.goto("/")
        trading(other)
        expect(says(other, UNREADABLE)).to_be_visible()
        region = withdraw(other)
        shown = (region.get_by_role("button").count(), region.get_by_label(TO_LABEL, exact=True).count())
        if shown != (0, 0):
            b.fail(f"a tab that cannot read the counter on load showed {shown[0]} buttons and {shown[1]} address fields")
    finally:
        other.close()
    stored = lost_intent(t, page, DESTS[5], "0.0001")
    other = t.ctx.new_page()
    try:
        other.goto("/")
        trading(other)
        expect(says(other, unknown("0.0001", DESTS[5]))).to_be_visible()
        before = len(posts(t))
        other.evaluate(GEN_FAILS)
        b.write(other, check_button(other))
        sends_nothing_after(t, other, before, "Check with an unreadable counter")
        if intent(page, t.account) != stored:
            b.fail(f"a Check with an unreadable counter changed the intent from {stored} to {intent(page, t.account)}")
    finally:
        other.close()
    resolve_kept(t, DESTS[5], "0.0001")


def older_other_account(t):
    page = t.page
    theirs = listed(t.b.page)
    if not theirs:
        b.fail("the other account has no withdrawals to list")
    oldest_b = min(w["id"] for w in theirs)
    newer = len([w for w in listed(page) if w["id"] > oldest_b])
    for n in range(max(0, OLDER_ROWS - newer)):
        pace(t, 1)
        made = direct(page, {"to": DESTS[n % len(DESTS)], "amount": "0.0001", "client_id": 900_000 + n})
        if made.status != 201:
            b.fail(f"a withdrawal made to page the history answered {made.status}: {made.text()}")
    page.reload()
    trading(page)
    older = page.locator("#withdrawals-older")
    expect(older).to_be_visible()
    first = page.get_by_role("list", name="Withdrawals").get_by_role("listitem").count()
    own = t.ctx.cookies()
    first_page = re.compile(r".*/v1/withdrawals\?limit=\d+$")
    try:
        page.evaluate(OLDER_HOLD)
        older.click()
        b.until(page, "window.__olderHeld > 0")
        page.route(first_page, lambda route: route.abort() if route.request.method == "GET" else route.continue_())
        session_of(t, t.b.ctx.cookies())
        with page.expect_response(lambda r: r.request.method == "GET" and "before=" in r.url and WITHDRAWALS.match(r.url)) as answer:
            page.evaluate("window.__releaseOlder()")
        got = answer.value.json()
        if got.get("account") != t.b.account or not any(w["id"] < oldest_b + 1 for w in got.get("withdrawals", [])):
            b.fail(f"the held older read was not answered with the other account's rows: {got}")
        expect(page.get_by_role("heading", name="Sign in", exact=True).or_(wrow(page, oldest_b))).to_be_visible()
        if wrow(page, oldest_b).count() or page.get_by_role("list", name="Withdrawals").get_by_role("listitem").count() > first:
            b.fail(f"an older withdrawals answer of the other account was shown in this account's list (row {oldest_b})")
        expect(page.get_by_role("heading", name="Sign in", exact=True)).to_be_visible()
        expect(page.get_by_text("your session ended; sign in again", exact=True)).to_be_visible()
    finally:
        page.unroute(first_page)
        t.ctx.add_cookies(own)
        page.reload()
        trading(page)


RECORDER = """(() => {
  window.__texts = new Set();
  window.__qrs = new Set();
  const qr = 'svg[aria-label="QR code of your deposit address"]';
  const look = (node) => {
    if (node.nodeType === 3) return window.__texts.add(node.data);
    if (node.nodeType !== 1) return;
    window.__texts.add(node.textContent);
    for (const svg of node.matches(qr) ? [node] : node.querySelectorAll(qr)) window.__qrs.add(svg.outerHTML);
  };
  new MutationObserver((records) => {
    for (const r of records) {
      if (r.type === "characterData") window.__texts.add(r.target.data);
      for (const n of r.addedNodes) look(n);
    }
  }).observe(document, { childList: true, subtree: true, characterData: true });
})()"""


def first_hold(name, match):
    return f"""(() => {{
  const realFetch = window.fetch;
  window.__{name}Held = 0;
  window.__{name}Gate = new Promise((done) => {{ window.__release_{name} = done; }});
  window.fetch = async (...args) => {{
    const url = String(args[0]);
    if (window.__{name}Held === 0 && {match}) {{
      window.__{name}Held += 1;
      await window.__{name}Gate;
    }}
    return realFetch(...args);
  }};
}})()"""


ADDRESS_HOLD = first_hold("address", 'url.includes("/v1/deposit-address?")')
DEPOSITS_HOLD = first_hold("deposits", 'url.includes("/v1/deposits?") && !url.includes("before=")')
OLDER_DEPOSITS_HOLD = first_hold("olderDeposits", 'url.includes("/v1/deposits?") && url.includes("before=")')


def qr_text(svg):
    size = int(re.search(r'<svg[^>]* width="(\d+)"', svg).group(1))
    image = Image.new("L", (size, size), 255)
    draw = ImageDraw.Draw(image)
    for x, y, w, h, fill in re.findall(r'<rect x="(\d+)" y="(\d+)" width="(\d+)" height="(\d+)" fill="(#[0-9a-f]{6})"', svg):
        draw.rectangle([int(x), int(y), int(x) + int(w) - 1, int(y) + int(h) - 1], fill=0 if fill == "#000000" else 255)
    return [r.bytes.decode() for r in zxingcpp.read_barcodes(image) if r.format == zxingcpp.BarcodeFormat.QRCode]


def recorded(page):
    texts = page.evaluate("[...window.__texts]")
    qrs = [q for svg in page.evaluate("[...window.__qrs]") for q in qr_text(svg)]
    return texts, qrs


def recorded_page(t, *scripts):
    page = t.ctx.new_page()
    page.set_default_timeout(b.WAIT_MS)
    for script in (RECORDER, *scripts):
        page.add_init_script(script)
    return page


def recorder_sees(t, address, txid):
    page = recorded_page(t)
    try:
        page.goto("/")
        trading(page)
        expect(funds(page).get_by_label("Your deposit address", exact=True)).to_have_text(address)
        expect(deposit(page, txid)).to_have_count(1)
        texts, qrs = recorded(page)
        if not any(address in x for x in texts) or address not in qrs or not any(f"Transaction {txid}" in x for x in texts):
            b.fail(f"the recorder did not see this account's own address {address}, its QR code or deposit {txid}: QR codes {qrs}")
    finally:
        page.close()


def swapped_answer(t, page, name, match, what, wanted, shown, needles):
    own = t.ctx.cookies()
    try:
        b.until(page, f"window.__{name}Held > 0")
        session_of(t, t.b.ctx.cookies())
        with page.expect_response(lambda r: r.request.method == "GET" and match(r.url)) as answer:
            page.evaluate(f"window.__release_{name}()")
        got = answer.value.json()
        if got.get("account") != t.b.account or not wanted(got):
            b.fail(f"the held {what} read was not answered for the other account: {got}")
        signed_out = page.get_by_role("heading", name="Sign in", exact=True)
        leak = page.get_by_text(re.compile("|".join(re.escape(n) for n in needles)))
        expect(signed_out.or_(leak).first).to_be_visible()
        never_shown(shown, (recorded(page), page.locator("body").inner_text()), needles)
        expect(signed_out).to_be_visible()
        expect(page.get_by_text("your session ended; sign in again", exact=True)).to_be_visible()
        never_shown(shown, (recorded(page), page.locator("body").inner_text()), needles)
    finally:
        t.ctx.add_cookies(own)


def never_shown(what, seen, needles):
    (texts, qrs), body = seen
    leaked = sorted({n for n in needles if any(n in x for x in texts) or n in body or n in qrs})
    if leaked:
        b.fail(f"{what} of the other account appeared on this account's page: {leaked}; QR codes seen {qrs}")


def back_to_trading(t):
    t.page.reload()
    trading(t.page)


def other_address_never_shown(t):
    page = recorded_page(t, ADDRESS_HOLD)
    try:
        page.goto("/")
        swapped_answer(t, page, "address", lambda u: "/v1/deposit-address?" in u, "deposit address",
                       lambda got: got.get("state") == "ready" and got.get("address") == BOUND_B,
                       "the deposit address or its QR code", [BOUND_B])
    finally:
        page.close()
        back_to_trading(t)
    recorder_sees(t, cd.BOUND, "f0" * 32)


def two_accounts_alone(t):
    driven(t, "address bind", "/internal/v1/address", {"account": t.account, "rail": cd.RAIL, "address": cd.BOUND})
    expect(funds(t.page).get_by_label("Your deposit address", exact=True)).to_have_text(cd.BOUND)
    credit(t, cd.BOUND, 2_000_000, "f0", 200)
    expect(deposit(t.page, "f0" * 32)).to_have_count(1)
    ctx, page, creds, account = other_account(t, BOUND_B, 50000, "b0", 210)
    t.b = types.SimpleNamespace(ctx=ctx, page=page, creds=creds, account=account)


def other_rows_never_shown(t):
    older_b = "b5" * 32
    credit(t, BOUND_B, 5000, "b5", 50)
    expect(deposit(t.b.page, older_b)).to_have_count(1)
    theirs = ["b0" * 32, older_b]
    page = recorded_page(t, DEPOSITS_HOLD)
    try:
        page.goto("/")
        swapped_answer(t, page, "deposits", lambda u: "/v1/deposits?" in u and "before=" not in u, "first deposits page",
                       lambda got: {d.get("txid") for d in got.get("deposits", [])} >= set(theirs),
                       "a deposit row", [f"Transaction {x}" for x in theirs])
    finally:
        page.close()
        back_to_trading(t)
    page = recorded_page(t)
    first_page = re.compile(r".*/v1/deposits\?limit=\d+$")
    try:
        page.goto("/")
        trading(page)
        older = page.locator("#deposits-older")
        expect(older).to_be_visible()
        page.evaluate(OLDER_DEPOSITS_HOLD)
        older.click()
        b.until(page, "window.__olderDepositsHeld > 0")
        page.route(first_page, lambda route: route.abort() if route.request.method == "GET" else route.continue_())
        swapped_answer(t, page, "olderDeposits", lambda u: "/v1/deposits?" in u and "before=" in u, "older deposits page",
                       lambda got: older_b in {d.get("txid") for d in got.get("deposits", [])},
                       "an older deposit row", [f"Transaction {older_b}"])
    finally:
        page.unroute(first_page)
        page.close()
        back_to_trading(t)
    recorder_sees(t, cd.BOUND, "f0" * 32)


def btc8(text):
    whole, _, frac = text.partition(".")
    return f"{int(whole)}.{(frac + '0' * 8)[:8]}"


REAL_WORDS = ["REAL MONEY", "Bitcoin mainnet", "USDT on Ethereum", "owner's list"]


def certification_words(t):
    page = t.page
    expect(page.locator("header #money")).to_have_text("TEST MONEY")
    names = [n.strip() for n in page.get_by_role("navigation", name="Views").first.get_by_role("link").all_inner_texts()]
    for view in [v for v in ("Trade", "Orders", "History", "Funds", "Account") if v in names]:
        b.show(page, view)
        page.wait_for_timeout(300)
        text = page.locator("body").inner_text()
        found = [w for w in REAL_WORDS if w in text]
        if found:
            sys.exit(f"FAIL: the certification page's {view} view shows {found}")
    b.show(page, "Funds")


CHECKS = [
    ("certification_mode_says_test_money_and_no_real_money_words", certification_words),
    ("deposit_block_says_testnet_coins_have_no_value_and_real_bitcoin_is_lost", deposit_block),
    ("the_deposit_limits_show_before_any_deposit", deposit_limits_before_any_deposit),
    ("the_deposit_limits_show_the_cap_and_what_is_left_today", the_deposit_limits_show_the_cap_and_what_is_left_today),
    ("other_btc_and_non_btc_rails_show_not_supported_and_ask_for_no_address", other_rails),
    ("the_vendored_qr_file_has_the_pinned_sha256", vendored_qr),
    ("the_faucet_is_absent_when_no_house_can_pay_it", faucet_absent),
    ("deposit_address_waits_as_pending_then_says_the_service_may_be_stopped", pending_address),
    ("the_served_qr_decodes_to_the_same_bytes_as_the_shown_and_copied_address", qr_matches),
    ("a_confirmation_count_change_shows_within_two_reads", confirmations_change),
    ("pending_then_credited_updates_without_navigation_and_raises_btc_available", pending_then_credited),
    ("a_removed_then_reincluded_deposit_shows_removed_then_pending", removed_then_reincluded),
    ("suspense_shows_operator_review_and_is_not_available", suspense),
    ("deposit_history_follows_next_to_the_end", history_to_the_end),
    ("an_over_cap_arrival_stays_visible_after_a_reload_without_a_supported_rail", over_cap_history),
    ("an_over_cap_arrival_stays_visible_when_the_address_read_fails", over_cap_address_fails),
    ("an_over_cap_arrival_is_shown_without_waiting_for_the_address_read", over_cap_address_slow),
    ("a_held_deposit_shows_amount_reason_and_next_step_and_no_faucet", held_deposit_shows_amount_reason_and_next_step_and_no_faucet),
    ("a_held_btc_deposit_hides_the_faucet_with_a_usdt_balance", a_held_btc_deposit_hides_the_faucet_with_a_usdt_balance),
    ("two_holds_with_the_same_txid_on_different_networks_are_two_rows", two_holds_with_the_same_txid_on_different_networks_are_two_rows),
    ("a_credited_hold_is_no_longer_listed_and_the_faucet_returns", a_credited_hold_is_no_longer_listed_and_the_faucet_returns),
    ("the_older_pages_line_shows_only_while_the_server_reports_more_held_deposits", the_older_pages_line_shows_only_while_the_server_reports_more_held_deposits),
    ("an_older_held_deposit_shows_and_hides_the_faucet_after_a_reload", an_older_held_deposit_shows_and_hides_the_faucet_after_a_reload),
    ("held_btc_shows_at_8_decimals_and_nonzero_after_a_request", held),
    ("a_failed_funds_read_shows_last_updated_then_not_current_after_30_s", failed_read),
    ("a_limit_change_shows_without_navigation_and_a_failed_rails_read_marks_it_not_current", limit_change),
    ("a_failed_balance_read_marks_balances_not_current_while_funds_reads_succeed", balance_stale),
    ("an_aborted_rails_read_marks_the_limit_line_not_current", rails_aborted),
    ("the_withdrawal_checks_start_with_funds_and_a_day_limit_of_0_1_btc", withdrawals_ready),
    ("no_withdrawal_form_without_web_locks", no_locks),
    ("address_checks_pass_the_bip173_and_bip350_vectors", address_vectors),
    ("address_amount_rail_and_client_id_refusals_answer_as_spiked", server_refusals),
    ("a_mainnet_regtest_or_mistyped_address_sends_nothing", bad_addresses),
    ("below_minimum_finer_than_a_satoshi_or_above_available_sends_nothing", bad_amounts),
    ("a_stale_or_failed_balance_read_disables_review", stale_balance),
    ("send_stays_disabled_until_the_testnet4_box_is_ticked", tick_box),
    ("edit_or_leaving_the_confirmation_sends_nothing", edit_or_leave),
    ("a_second_tab_warns_of_a_live_withdrawal_with_the_same_address_and_amount", second_tab_warns),
    ("requested_sending_sent_completed_update_without_navigation", states_update),
    ("a_double_click_on_send_sends_one_request", double_click),
    ("failed_says_failed_and_the_hold_returns_and_claims_no_txid", failed),
    ("a_failure_reversal_shows_the_state_the_api_reports_and_the_hold_again", reversal),
    ("completed_names_the_attempt_with_the_block_when_there_are_two_attempts", two_attempts),
    ("cancel_returns_the_hold_and_a_lost_cancel_is_not_resent", cancels),
    ("a_held_answer_then_history_clear_stops_a_waiting_confirmation", held_answer_clear),
    ("two_confirmations_released_at_once_in_two_tabs_make_one_request", two_at_once),
    ("a_send_waiting_for_the_lock_then_unticked_or_edited_sends_nothing", waiting_then_undone),
    ("a_history_read_held_while_another_tab_sends_and_clears_sends_nothing", held_history_read),
    ("a_counter_write_that_fails_at_a_clear_stops_a_waiting_confirmation", counter_write_fails),
    ("check_waits_while_the_original_send_holds_the_lock", check_waits),
    ("resuming_is_treated_as_unknown_and_check_resolves_it", resuming),
    ("frozen_and_clock_show_their_words", frozen_and_clock),
    ("while_an_intent_is_unresolved_no_new_review_is_offered", no_review_while_unresolved),
    ("a_lost_send_survives_a_reload_and_check_makes_exactly_one_withdrawal", reload_mid_send),
    ("insufficient_after_another_session_spends_shows_review_again", insufficient),
    ("after_the_original_is_abandoned_check_gets_429_or_5xx_and_the_intent_stays", abandoned_check_429),
    ("a_session_switched_to_another_account_in_another_tab_sends_nothing", session_switched),
    ("a_session_switched_after_the_session_read_or_at_the_csrf_retry_makes_no_withdrawal", session_switch_mid_send),
    ("a_storage_read_failure_keeps_the_intent_and_opens_no_form", storage_unreadable),
    ("a_storage_read_that_fails_after_the_first_one_sends_nothing_on_send_or_check", later_read_fails),
    ("a_counter_read_that_fails_shows_only_the_unreadable_line_on_load_and_check_sends_nothing", counter_unreadable),
    ("another_accounts_history_with_the_same_client_id_keeps_the_intent", other_history_same_id),
    ("sign_out_clears_the_funds_part_but_keeps_an_unresolved_intent", sign_out_clears),
    ("an_unresolved_intent_survives_sign_out_and_shows_only_to_its_account", only_its_account),
    ("sign_out_with_a_held_answer_releases_the_lock_for_other_tabs", sign_out_held),
    ("hostile_values_render_as_text_only", hostile),
    ("an_older_withdrawals_page_of_another_account_is_not_shown", older_other_account),
    ("another_accounts_deposit_address_never_shows_on_this_page", other_address_never_shown),
    ("another_accounts_deposit_rows_never_show_on_this_page", other_rows_never_shown),
    ("limit_after_a_cancel_paused_after_a_shortage_and_rate_show_their_words", limit_and_rate_and_paused),
    ("a_set_up_claim_after_a_read_burst_over_20_a_second_is_answered_not_refused", claim_after_a_read_burst),
    ("a_tab_opened_after_a_read_burst_over_20_a_second_starts_without_a_429", tab_after_a_read_burst),
    ("a_429_on_each_start_read_in_turn_still_reaches_trading_by_itself_within_the_back_off", start_reads_refused),
    ("a_start_read_retry_after_sign_out_and_sign_in_as_another_account_sends_nothing_and_shows_the_new_account", retry_after_switch),
    ("refresh_keys_clicks_under_sustained_429_keep_one_retry_backing_off", keys_retries_kept_to_one),
]


ALONE = {
    "another_accounts_deposit_address_never_shows_on_this_page": two_accounts_alone,
    "another_accounts_deposit_rows_never_show_on_this_page": two_accounts_alone,
    "a_start_read_retry_after_sign_out_and_sign_in_as_another_account_sends_nothing_and_shows_the_new_account": two_accounts_alone,
}


def chosen():
    only = os.environ.get("FBX_FUNDS_CHECK")
    if not only:
        return CHECKS
    names = only.split(",")
    missing = [n for n in names if n not in dict(CHECKS)]
    if missing:
        b.fail(f"no funds check is named {', '.join(missing)}")
    picked = [c for c in CHECKS if c[0] in names]
    repeat = int(os.environ.get("FBX_FUNDS_REPEAT", "1"))
    if repeat < 1:
        b.fail(f"FBX_FUNDS_REPEAT must be 1 or more, not {repeat}")
    return picked * repeat


def main():
    b.ready()
    with sync_playwright() as p:
        browser = p.chromium.launch()
        run = b.Run(browser, None)
        ctx, page = run.context()
        logged(ctx)
        ctx.grant_permissions(["clipboard-read", "clipboard-write"], origin=b.BASE)
        ctx.on("request", lambda r: spent(ctx) if r.method in ("POST", "DELETE") and r.url.startswith(POST) else None)
        ctx.add_init_script(CSP_WATCH)
        page.goto("/")
        b.heading(page, "Sign in")
        creds = make_account(page)
        expect(b.history_items(page, "Account opened")).to_have_count(1)
        b.show(page, "Funds")
        t = types.SimpleNamespace(browser=browser, run=run, ctx=ctx, page=page, failed=[], account=b.session(page)["account"], creds=creds, resuming=0,
                                  driver=cd.Driver(cd.CUSTODY_PORT, FUNDS, HOST),
                                  operator=cd.Driver(cd.OPERATOR_PORT, FUNDS, HOST, role="operator"))
        picked = chosen()
        if os.environ.get("FBX_FUNDS_CHECK"):
            for set_up in dict.fromkeys(ALONE[n] for n, _ in picked if n in ALONE):
                set_up(t)
        for name, fn in picked:
            check(t, name, fn)
        ctx.close()
        browser.close()
    print(f"PASS: the exchange answered 503 resuming {t.resuming} times; each was resent with the same client_id through Check (S25)", flush=True)
    small = [s for s in TICKS if min(s) < b.TARGET_MIN_PX]
    if small or (not TICKS and not os.environ.get("FBX_FUNDS_CHECK")):
        t.failed.append("V2b checkbox_target_is_at_least_24px")
        print(f"FAIL: V2b checkbox_target_is_at_least_24px: the withdrawal tick measured {small or 'never'}", flush=True)
    elif not TICKS:
        print("NOT RUN: V2b checkbox_target_is_at_least_24px: no picked check reached the withdrawal confirmation", flush=True)
    else:
        print(f"PASS: V2b checkbox_target_is_at_least_24px: the withdrawal tick was at least {b.TARGET_MIN_PX} px each way in all {len(TICKS)} confirmations", flush=True)
    sent_disabled = any("Send withdrawal" in e for e in CONTRAST.exempt)
    if CONTRAST.problems or (not CONTRAST.count and not os.environ.get("FBX_FUNDS_CHECK")) or (CONTRAST.count and not sent_disabled):
        t.failed.append("V4b withdrawal_confirmation_meets_wcag_aa_as_rendered")
        print(f"FAIL: V4b withdrawal_confirmation_meets_wcag_aa_as_rendered: {CONTRAST.problems[:12] or 'never measured, or Send withdrawal was not listed as disabled'}", flush=True)
    elif not CONTRAST.count:
        print("NOT RUN: V4b withdrawal_confirmation_meets_wcag_aa_as_rendered: no picked check reached the withdrawal confirmation", flush=True)
    else:
        print(f"PASS: V4b withdrawal_confirmation_meets_wcag_aa_as_rendered: {CONTRAST.count} readings in light and dark; lowest {CONTRAST.summary()}; "
              f"exempt as disabled: {sorted(CONTRAST.exempt)}", flush=True)
    if t.failed:
        b.fail(f"{len(t.failed)} funds checks failed: {', '.join(t.failed)}")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        b.fail(f"{type(e).__name__}: {e}")
