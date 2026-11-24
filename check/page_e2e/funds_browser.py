import hashlib
import io
import json
import re
import sys
import time
import types
from pathlib import Path

import zxingcpp
from PIL import Image
from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b
import custody_driver as cd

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
ADDRESS_WAIT_MS = 120_000
STALE_S = 30
OLDER = 10


def limits_line(day):
    return re.compile(r"^At least 0\.0001 BTC\. Your BTC limit is " + re.escape(day) + r" a day \(UTC\), over all BTC routes, as of "
                      r"\d\d:\d\d:\d\d UTC\. Cancelled withdrawals still count toward it\. The exchange's own daily limit can refuse "
                      r"sooner\. No exchange fee; the exchange pays the network fee\.$")


CSP_WATCH = """
(() => {
  window.__csp = [];
  document.addEventListener("securitypolicyviolation", (e) => window.__csp.push(`${e.violatedDirective} ${e.blockedURI}`));
})();
"""


def funds(page):
    return page.get_by_role("region", name="Funds")


def deposits(page):
    return page.get_by_role("list", name="Deposits").get_by_role("listitem")


def deposit(page, txid):
    return deposits(page).filter(has_text=f"Transaction {txid}")


def check(t, name, fn):
    try:
        fn(t)
    except SystemExit:
        t.failed.append(name)
        print(f"FAIL: {name}", flush=True)
        return
    except Exception as e:
        t.failed.append(name)
        print(f"FAIL: {name}: {type(e).__name__}: {str(e)[:1500]}", flush=True)
        return
    b.passed(name)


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
    if not any(r.url == b.BASE + "/vendor/qrcode.js" for r in t.run.requests):
        b.fail("the page did not load /vendor/qrcode.js")


def faucet_empty(t):
    page = t.page
    b.write(page, page.get_by_role("button", name="Claim faucet"))
    expect(b.status_line(page)).to_have_text("The faucet is empty; ask the operator.")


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
    try:
        page = ctx.new_page()
        page.set_default_timeout(b.WAIT_MS)
        asked = []
        page.on("request", lambda r: asked.append(r.url) if "/v1/deposit-address" in r.url else None)
        page.clock.install()
        page.goto("/")
        b.heading(page, "Trading")
        region = funds(page)
        expect(region.get_by_text(BEING_MADE, exact=True)).to_be_visible()
        if region.get_by_text(NOT_READY, exact=True).count():
            b.fail("the address is called not ready before 2 minutes")
        page.clock.run_for(ADDRESS_WAIT_MS - 10_000)
        page.wait_for_timeout(500)
        if region.get_by_text(NOT_READY, exact=True).count():
            b.fail("the address is called not ready before 2 minutes passed on the page's clock")
        page.clock.run_for(15_000)
        expect(region.get_by_text(NOT_READY, exact=True)).to_be_visible()
        expect(region.get_by_text(BEING_MADE, exact=True)).to_be_visible()
        before = len(asked)
        deadline = time.monotonic() + 20
        while len(asked) < before + 2:
            if time.monotonic() > deadline:
                b.fail(f"the page stopped reading a pending address: {len(asked) - before} reads in 20 s after it said not ready")
            page.wait_for_timeout(200)
    finally:
        ctx.close()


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
    expect(page.get_by_label("BTC held for withdrawals")).to_have_text("0")
    csrf = b.session(page)["csrf"]
    body = {"asset": "BTC", "network": "bitcoin-testnet4", "to": "tb1pqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqkgkkf5",
            "amount": "0.0001", "client_id": 4242}
    answer = page.request.post("/v1/withdrawals", data=json.dumps(body),
                               headers={"Content-Type": "application/json", "Origin": b.BASE, "X-CSRF-Token": csrf})
    if answer.status != 201:
        b.fail(f"the withdrawal request answered {answer.status}: {answer.text()}")
    given = page.request.get("/v1/balance").json()["btc_held"]
    if given != "0.0001":
        b.fail(f"the exchange gives btc_held {given!r}")
    expect(page.get_by_label("BTC held for withdrawals")).to_have_text(given)
    expect(page.get_by_label("BTC available")).to_have_text("0.00030000")


def last_good(t, pattern):
    done = [r["done"] for r in t.run.timeline.values() if r["status"] == 200 and pattern.match(b.BASE + r["path"]) and r["done"]]
    return max(done) if done else None


def failed_read(t):
    page = t.page
    region = funds(page)
    freshness = region.get_by_label("Funds freshness")
    expect(freshness).to_have_text("")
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
        expect(deposits(page)).to_have_count(3 + OLDER)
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


CHECKS = [
    ("deposit_block_says_testnet_coins_have_no_value_and_real_bitcoin_is_lost", deposit_block),
    ("other_btc_and_non_btc_rails_show_not_supported_and_ask_for_no_address", other_rails),
    ("the_vendored_qr_file_has_the_pinned_sha256", vendored_qr),
    ("the_faucet_says_it_is_empty_in_words", faucet_empty),
    ("deposit_address_waits_as_pending_then_says_the_service_may_be_stopped", pending_address),
    ("the_served_qr_decodes_to_the_same_bytes_as_the_shown_and_copied_address", qr_matches),
    ("a_confirmation_count_change_shows_within_two_reads", confirmations_change),
    ("pending_then_credited_updates_without_navigation_and_raises_btc_available", pending_then_credited),
    ("a_removed_then_reincluded_deposit_shows_removed_then_pending", removed_then_reincluded),
    ("suspense_shows_operator_review_and_is_not_available", suspense),
    ("deposit_history_follows_next_to_the_end", history_to_the_end),
    ("held_btc_shows_as_given_and_nonzero_after_a_request", held),
    ("a_failed_funds_read_shows_last_updated_then_not_current_after_30_s", failed_read),
    ("a_limit_change_shows_without_navigation_and_a_failed_rails_read_marks_it_not_current", limit_change),
]


def main():
    b.ready()
    with sync_playwright() as p:
        browser = p.chromium.launch()
        run = b.Run(browser, None)
        ctx, page = run.context()
        ctx.grant_permissions(["clipboard-read", "clipboard-write"], origin=b.BASE)
        ctx.add_init_script(CSP_WATCH)
        page.goto("/")
        b.heading(page, "Sign in")
        b.next_account(page)
        t = types.SimpleNamespace(browser=browser, run=run, ctx=ctx, page=page, failed=[], account=b.session(page)["account"],
                                  driver=cd.Driver(cd.CUSTODY_PORT, FUNDS, HOST),
                                  operator=cd.Driver(cd.OPERATOR_PORT, FUNDS, HOST, role="operator"))
        for name, fn in CHECKS:
            check(t, name, fn)
        ctx.close()
        browser.close()
    if t.failed:
        b.fail(f"{len(t.failed)} funds checks failed: {', '.join(t.failed)}")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        b.fail(f"{type(e).__name__}: {e}")
