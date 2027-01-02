import json
import re
import time

import browser as b
from playwright.sync_api import expect

DESKTOP = {"width": 1280, "height": 800}
TABLET = {"width": 820, "height": 1180}
PHONE = {"width": 390, "height": 844}
NARROW = {"width": 320, "height": 800}
DROP = "**/v1/orders"
IOC_HINT = "Takes part in the next batch result only, even if that batch holds or makes no trade; anything unfilled is then cancelled."
OPERATOR_NOTE = ("The exchange's operator runs a bot that places test orders on both sides, priced from Coinbase and checked against Kraken. "
                 "It trades as an ordinary account on test funds, can set the batch price, and may trade with you. "
                 "It can stop at any time; liquidity is never guaranteed.")
WAITS = "Waits until someone takes the other side. A buyer who takes it may pay up to their full limit."
LOGIN_START = re.compile(r".*/auth/self-service/login/browser(\?.*)?$")
LOGIN_SUBMIT = re.compile(r".*/auth/self-service/login\?flow=.*")
OUTSIDE_NONE = "Outside price: none now."
OUTSIDE_OLD = "Outside price not current."
PLACES = """
(sels) => {
  const bar = document.querySelector("body > header").getBoundingClientRect();
  const tabs = document.getElementById("tabs");
  const low = tabs && tabs.checkVisibility() ? tabs.getBoundingClientRect().top : innerHeight;
  return sels.map((s) => {
    const e = document.querySelector(s);
    if (!e) return [s, "missing"];
    if (!e.checkVisibility()) return [s, "hidden"];
    const r = e.getBoundingClientRect();
    let top = bar.bottom, bottom = low;
    for (let n = e.parentElement; n && n !== document.body; n = n.parentElement) {
      if (["auto", "scroll", "hidden", "clip"].includes(getComputedStyle(n).overflowY)) {
        const c = n.getBoundingClientRect();
        top = Math.max(top, c.top);
        bottom = Math.min(bottom, c.bottom);
      }
    }
    if (r.height === 0 || r.top < top - 0.5 || r.bottom > bottom + 0.5 || r.left < -0.5 || r.right > innerWidth + 0.5) {
      return [s, `at x ${Math.round(r.left)}-${Math.round(r.right)}, y ${Math.round(r.top)}-${Math.round(r.bottom)}; clear area y ${Math.round(top)}-${Math.round(bottom)}`];
    }
    return [s, null];
  });
}
"""
FOCUSED = """
() => {
  const e = document.activeElement;
  if (!e || e === document.body) return null;
  const bar = document.querySelector("body > header");
  const tabs = document.getElementById("tabs");
  if (bar.contains(e) || tabs.contains(e) || e.closest(".sitebar")) return { inBar: true };
  const r = e.getBoundingClientRect();
  const top = bar.getBoundingClientRect().bottom;
  const low = tabs.checkVisibility() ? tabs.getBoundingClientRect().top : innerHeight;
  const name = e.tagName === "INPUT" || e.tagName === "SELECT" ? `${e.type} ${e.name} ${e.id}` : (e.getAttribute("aria-label") || e.textContent || e.id || "").trim().slice(0, 40);
  return { inBar: false, what: `${e.tagName.toLowerCase()} ${name}`,
    top: r.top, bottom: r.bottom, clearTop: top, clearBottom: low };
}
"""
KEPT = """
(sel) => {
  const band = (e) => {
    const bar = document.querySelector("body > header").getBoundingClientRect();
    const tabs = document.getElementById("tabs");
    let top = bar.bottom, bottom = tabs && tabs.checkVisibility() ? tabs.getBoundingClientRect().top : innerHeight;
    for (let n = e.parentElement; n && n !== document.body; n = n.parentElement) {
      if (["auto", "scroll", "hidden", "clip"].includes(getComputedStyle(n).overflowY)) {
        const c = n.getBoundingClientRect();
        top = Math.max(top, c.top);
        bottom = Math.min(bottom, c.bottom);
      }
    }
    const r = e.getBoundingClientRect();
    return { top: r.top, bottom: r.bottom, clearTop: top, clearBottom: bottom };
  };
  const rows = [...document.querySelectorAll(sel + " [data-receipt]")].map((e) => ({ key: e.dataset.receipt, ...band(e) }));
  const a = document.activeElement;
  return { rows, active: a && a.dataset && a.dataset.receipt ? { key: a.dataset.receipt, ...band(a) } : null };
}
"""
REDRAWS = """
([want, wait]) => new Promise((done, failed) => {
  const list = document.getElementById("open-orders");
  let n = 0;
  const seen = new MutationObserver(() => {
    n += 1;
    if (n >= want) {
      seen.disconnect();
      done(n);
    }
  });
  seen.observe(list, { childList: true });
  setTimeout(() => {
    seen.disconnect();
    failed(new Error(`Open orders was redrawn ${n} times, not ${want}`));
  }, wait);
})
"""
ACTIVE_LABEL = "() => document.activeElement && document.activeElement.getAttribute('aria-label')"
WORDMARK = """
() => {
  const mark = document.querySelector(".wordmark");
  const head = document.querySelector("body > header").getBoundingClientRect();
  const r = mark.getBoundingClientRect();
  const found = [];
  if (r.top < head.top - 0.5 || r.bottom > head.bottom + 0.5 || r.left < head.left - 0.5 || r.right > head.right + 0.5) {
    found.push(`the wordmark at y ${Math.round(r.top)}-${Math.round(r.bottom)} leaves the header at y ${Math.round(head.top)}-${Math.round(head.bottom)}`);
  }
  for (const e of document.querySelectorAll("body *")) {
    if (e.closest(".brand") || e.contains(mark) || !e.checkVisibility()) continue;
    const o = e.getBoundingClientRect();
    if (o.width && o.height && o.left < r.right && o.right > r.left && o.top < r.bottom && o.bottom > r.top) {
      found.push(`${e.tagName.toLowerCase()}${e.id ? "#" + e.id : ""} overlaps the wordmark`);
    }
  }
  for (let i = 1; i < 6; i += 1) {
    for (let j = 1; j < 4; j += 1) {
      const x = r.left + (r.width * i) / 6, y = r.top + (r.height * j) / 4;
      const hit = document.elementFromPoint(x, y);
      if (!hit || !hit.closest(".brand")) found.push(`at ${Math.round(x)},${Math.round(y)} the top element is ${hit ? hit.tagName.toLowerCase() + (hit.id ? "#" + hit.id : "") : "none"}`);
    }
  }
  return found;
}
"""
GAPS = """
(least) => {
  const found = [];
  let n = 0;
  for (const label of document.querySelectorAll("label[for]")) {
    const field = document.getElementById(label.htmlFor);
    if (!field || !label.checkVisibility() || !field.checkVisibility()) continue;
    n += 1;
    const a = label.getBoundingClientRect(), b = field.getBoundingClientRect();
    const gap = Math.max(b.top - a.bottom, a.top - b.bottom, b.left - a.right, a.left - b.right);
    if (gap < least - 0.5) found.push(`${label.textContent.trim().slice(0, 40)}: ${gap.toFixed(1)} px from its field`);
  }
  return [n, found];
}
"""
CORE = ["#p-reference .ref-price", "#b-usdt_available", "#b-btc_available", "fieldset.side", "#price", "#size", ".quick",
        "fieldset.seg:not(.side)", "#go", "#order-outcome", "#open-orders li"]
PHONE_CORE = ["#p-reference .ref-price", "#p-outside", "fieldset.side", "#price", "#size", ".quick", "fieldset.seg:not(.side)", "#go", "#order-outcome"]


def link(page, view):
    return page.get_by_role("navigation", name="Views").get_by_role("link", name=view, exact=True)


def current(page, view):
    expect(link(page, view)).to_have_attribute("aria-current", "page")


def misplaced(page, sels):
    return [f"{s} {why}" for s, why in page.evaluate(PLACES, sels) if why]


def top(page):
    page.evaluate("window.scrollTo(0, 0)")
    page.wait_for_timeout(100)


def deletes(run):
    return [r for r in run.requests if r.method == "DELETE" and r.url == b.BASE + "/v1/orders"]


def posts(run, start=0):
    return [r for r in run.requests[start:] if r.method == "POST" and r.url == b.BASE + "/v1/orders"]


def signed_out_routes(run, page):
    page.goto("/#account")
    b.heading(page, "Sign in")
    if page.url != b.BASE + "/":
        b.fail(f"AR1 signed_out_any_hash_shows_sign_in_then_trade: signed out, /#account shows Sign in but keeps {page.url}")
    account = b.enrolled_account(page)
    current(page, "Trade")
    if page.url != b.BASE + "/":
        b.fail(f"AR1 signed_out_any_hash_shows_sign_in_then_trade: after sign-in the page is at {page.url}, not Trade at /")
    b.passed("AR1 signed_out_any_hash_shows_sign_in_then_trade: signed out, /#account shows Sign in and the hash is cleared; after sign-in the page opens Trade")
    return account


def sign_in_limits(run, email, password):
    ctx, page = run.context(viewport=DESKTOP)
    page.goto("/")
    b.heading(page, "Sign in")
    start, submit = b.Switch(page, LOGIN_START), b.Switch(page, LOGIN_SUBMIT)
    alert = page.get_by_role("alert")

    def told(switch, words, button):
        switch.act = lambda route: route.fulfill(status=429, headers={"Cache-Control": "no-store"}, json={"code": "sign_in_code_rate", "message": words})
        page.get_by_role("button", name=button, exact=True).click()
        expect(alert).to_have_text(words)
        expect(b.status_line(page)).to_have_text("")
        switch.off()

    page.get_by_label("Email").fill(email)
    page.get_by_label("Password").fill(password)
    told(start, "stand-in limit on starting to sign in", "Sign in")
    told(submit, "stand-in limit on the password step", "Sign in")
    page.get_by_role("button", name="Sign in", exact=True).click()
    b.heading(page, "Authenticator code")
    page.get_by_label("Code").fill("000000")
    told(submit, "stand-in limit on the code step", "Continue")
    b.heading(page, "Authenticator code")
    run.close(ctx)
    b.passed("SL1 a_sign_in_over_a_limit_shows_the_exchanges_own_message: a 429 on starting to sign in, on the password step and on the authenticator step shows the answer's message on the same screen, not an outage")


def new_user_on_a_phone(page):
    start = page.get_by_role("region", name="Start with test money", exact=True)
    get = start.get_by_role("button", name="Get test money", exact=True)
    expect(page.get_by_label("USDT available")).to_have_text("0.000000")
    expect(start).to_have_count(0)
    for size in (NARROW, PHONE):
        page.set_viewport_size(size)
        top(page)
        expect(start.get_by_label("Your balance", exact=True)).to_have_text("Your balance: 0.000000 USDT, 0.00000000 BTC")
        expect(start.get_by_text(OPERATOR_NOTE, exact=True)).to_be_visible()
        found = misplaced(page, ["#start-balance", "#start-note", "#start-claim"])
        if found or b.sideways(page) > 0 or get.bounding_box()["height"] < b.TARGET_PX:
            b.fail(f"NU1 a_new_user_on_a_phone_sees_the_balance_and_get_test_money_on_the_first_screen: at {size} {found}, {b.sideways(page)} px sideways")
    b.write(page, get)
    expect(page.get_by_label("Available to spend", exact=True)).to_contain_text("Available: 10000.000000 USDT.")
    expect(page.locator("#c-start")).to_have_count(0)
    page.set_viewport_size(DESKTOP)
    b.passed("NU1 a_new_user_on_a_phone_sees_the_balance_and_get_test_money_on_the_first_screen: at 320 and 390 px wide the first Trade screen of an empty account shows its balance, the liquidity note and Get test money, one press credits it, and the block then goes")


def faucet_refusals(page):
    faucet = b.Switch(page, "**/v1/faucet")
    said = {"faucet_rate": "too many faucet claims from your network; try again tomorrow",
            "faucet_paused": "the faucet has paid its limit for today; try again tomorrow"}
    for code, message, words in [*((c, m, m) for c, m in said.items()), ("rate", "over 20 requests a second", "too many requests; wait a moment")]:
        faucet.act = lambda route, code=code, message=message: route.fulfill(
            status=429, headers={"Cache-Control": "no-store"}, json={"code": code, "message": message})
        b.write(page, page.get_by_role("button", name="Claim faucet"))
        expect(b.status_line(page)).to_have_text(words)
    faucet.off()
    b.settled(page)
    b.passed("FR1 a_faucet_refusal_shows_the_exchanges_own_message: a network over its daily claims and a faucet over its daily limit are told so, not to wait a moment")


def waiting_said(page):
    card, line = page.locator("#wait-note"), page.locator("#wait-line")
    b.settled(page)
    expect(card).to_have_text("")
    b.place(page, "buy", "90000.00", "0.0001")
    expect(b.status_line(page)).to_contain_text("accepted as order")
    expect(card).to_have_text(WAITS)
    expect(card).to_be_visible()
    page.set_viewport_size(PHONE)
    expect(line).to_have_text(WAITS)
    expect(line).to_be_visible()
    page.set_viewport_size(DESKTOP)
    b.cancel_all(page)
    expect(card).to_have_text("")
    expect(line).to_have_text("")
    b.settled(page)
    b.passed("WT1 an_accepted_order_that_waits_says_so: while a good-till-cancelled order is open, Trade says it waits for the other side and what a buyer who takes it may pay, at 1280 and 390 px wide, and no longer once it is cancelled")


def views_one_step(page):
    page.set_viewport_size(DESKTOP)
    b.show(page, "Trade")
    for name in ("Create key", "Change password"):
        if page.get_by_role("button", name=name, exact=True).count():
            b.fail(f"NV1 occasional_tasks_are_not_on_trade: {name} shows on Trade")
    for role, name in (("region", "Funds"), ("list", "History"), ("table", "API keys")):
        if page.get_by_role(role, name=name, exact=True).count():
            b.fail(f"NV1 occasional_tasks_are_not_on_trade: the {role} {name} shows on Trade")
    b.passed("NV1 occasional_tasks_are_not_on_trade: API keys, Change password, deposits and withdrawals and the full history are not on Trade at 1280x800")
    sizes = []
    for size, views in ((DESKTOP, (("Funds", "region", "Funds"), ("History", "heading", "History"), ("Account", "heading", "API keys"))),
                        (PHONE, (("Orders", "heading", "Open orders"), ("History", "heading", "History"), ("Funds", "region", "Funds"),
                                 ("Account", "heading", "API keys")))):
        page.set_viewport_size(size)
        for view, role, name in views:
            b.show(page, "Trade")
            link(page, view).click()
            current(page, view)
            expect(page.get_by_role(role, name=re.compile("^" + name), exact=False).first).to_be_visible()
            if link(page, "Trade").get_attribute("aria-current") is not None:
                b.fail(f"NV2 each_view_is_one_interaction_from_trade: Trade is still marked current on {view}")
            link(page, "Trade").click()
            current(page, "Trade")
        sizes.append(f"{size['width']}x{size['height']}")
    b.passed(f"NV2 each_view_is_one_interaction_from_trade: at {' and '.join(sizes)}, one click from Trade shows each view's heading and moves aria-current, and one click returns")
    page.set_viewport_size(DESKTOP)
    link(page, "History").click()
    current(page, "History")
    link(page, "Account").click()
    current(page, "Account")
    page.go_back()
    current(page, "History")
    page.go_back()
    current(page, "Trade")
    page.go_forward()
    current(page, "History")
    b.show(page, "Trade")
    b.passed("NV3 back_returns_to_the_previous_view: Trade, History, Account, then Back shows History and Trade, and Forward History again")


def phone_bar(page):
    page.set_viewport_size(PHONE)
    bar = page.get_by_role("navigation", name="Views")
    expect(bar).to_have_count(1)
    links = bar.get_by_role("link")
    found = []
    n = links.count()
    if not 1 <= n <= 5:
        found.append(f"{n} links")
    for i in range(n):
        box = links.nth(i).bounding_box()
        words = links.nth(i).inner_text().strip()
        if not words or box["height"] < b.TARGET_PX or box["width"] < b.TARGET_PX:
            found.append(f"{words!r} {box['width']:.0f}x{box['height']:.0f}")
    marked = bar.locator("a[aria-current=page]").count()
    edge = page.evaluate("(() => { const r = document.getElementById('tabs').getBoundingClientRect(); return [r.bottom, innerHeight, getComputedStyle(document.getElementById('tabs')).position]; })()")
    if marked != 1 or edge[2] != "fixed" or abs(edge[0] - edge[1]) > 0.5:
        found.append(f"{marked} marked current; bar bottom {edge}")
    if found:
        b.fail(f"NV4 phone_bar_has_at_most_5_labelled_targets_44px_tall: {found}")
    labels = [links.nth(i).inner_text().strip() for i in range(n)]
    b.passed(f"NV4 phone_bar_has_at_most_5_labelled_targets_44px_tall: at 390x844 the fixed bottom bar holds {n} labelled links {labels}, each at least {b.TARGET_PX} px, one marked current")
    page.set_viewport_size(DESKTOP)


def reference_text(page):
    m = page.request.get("/v1/markets").json()
    whole, _, frac = m["reference"]["price"].partition(".")
    return f"{whole}.{(frac + '00')[:2]}", m


def buy_in_three(run, page):
    if run.seller:
        status, v = b.signed(run.seller, "DELETE", "/v1/orders")
        if status != 200:
            b.fail(f"the second account's cancel all answered {status}: {v}")
    ref, _ = reference_text(page)
    done = []
    for size in (DESKTOP, TABLET, PHONE):
        page.set_viewport_size(size)
        b.show(page, "Trade")
        b.settled(page)
        page.get_by_label("Price").fill("")
        page.get_by_label("Size").fill("")
        top(page)
        use = page.get_by_role("button", name=f"Use reference {ref} as my limit", exact=True)
        expect(use).to_be_enabled()
        before = len(run.requests)
        scrolled = []
        use.click()
        scrolled.append(page.evaluate("scrollY"))
        page.get_by_label("Size").fill("0.001")
        scrolled.append(page.evaluate("scrollY"))
        with page.expect_response(lambda r: r.url == b.BASE + "/v1/orders" and r.request.method == "POST"):
            page.get_by_role("button", name="Buy BTC", exact=True).click()
        scrolled.append(page.evaluate("scrollY"))
        b.settled(page)
        outcome = page.get_by_label("Order outcome", exact=True)
        expect(outcome).to_contain_text("accepted as order")
        order = re.search(r"accepted as order (\d+)", outcome.inner_text()).group(1)
        scrolled.append(page.evaluate("scrollY"))
        sent = posts(run, before)
        if len(sent) != 1 or json.loads(sent[0].post_data or "{}").get("lots") != 10:
            b.fail(f"IA1 buy_0001_btc_takes_at_most_4_interactions_and_0_scrolls: {len(sent)} orders sent at {size}: {[r.post_data for r in sent]}")
        if any(scrolled):
            b.fail(f"IA1 buy_0001_btc_takes_at_most_4_interactions_and_0_scrolls: the page scrolled to {scrolled} at {size}")
        if size is PHONE:
            expect(page.locator("#orders-summary")).to_contain_text("open order")
            b.show(page, "Orders")
        rows = page.get_by_role("list", name="Open orders").get_by_role("listitem").filter(has_text=f"order {order} ")
        expect(rows).to_have_count(1)
        expect(rows).to_contain_text(f"{ref} × 0.00100000 BTC")
        done.append(f"{size['width']}x{size['height']} order {order}")
    page.set_viewport_size(DESKTOP)
    b.show(page, "Trade")
    b.passed(f"IA1 buy_0001_btc_takes_at_most_4_interactions_and_0_scrolls: Use reference, type 0.001 and Buy BTC (3 interactions) placed one order each at {', '.join(done)}, with scrollY 0 after every step, each then in Open orders")


def one_screen(page):
    page.set_viewport_size(DESKTOP)
    page.reload()
    b.heading(page, "Trading")
    b.settled(page)
    expect(page.locator("#open-orders li").first).to_be_visible()
    expect(page.get_by_role("status")).to_have_text("")
    top(page)
    found = misplaced(page, CORE)
    height = page.evaluate("document.documentElement.scrollHeight")
    if found or height > DESKTOP["height"]:
        b.fail(f"OS1 trade_core_visible_at_1280x800_zero_scroll: {found}; document {height} px tall")
    b.passed(f"OS1 trade_core_visible_at_1280x800_zero_scroll: the reference price, both available balances, the whole ticket with Buy BTC and its outcome line and the first open order are inside the viewport below the bar at scroll 0, and the document is {height} px tall")
    page.set_viewport_size(TABLET)
    top(page)
    found = misplaced(page, CORE)
    if found:
        b.fail(f"OS2 trade_core_visible_at_820x1180_zero_scroll: {found}")
    b.passed("OS2 trade_core_visible_at_820x1180_zero_scroll: the same set is inside the viewport at scroll 0")
    page.set_viewport_size(PHONE)
    top(page)
    found = misplaced(page, PHONE_CORE)
    height = page.evaluate("document.documentElement.scrollHeight")
    b.place(page, "buy", "90000.00", "0.0001")
    expect(b.status_line(page)).to_contain_text("accepted as order")
    top(page)
    found += [f"with a message: {f}" for f in misplaced(page, PHONE_CORE + ["#status"])]
    told = page.evaluate("document.documentElement.scrollHeight")
    if found or height > PHONE["height"] or told > PHONE["height"]:
        b.fail(f"OP1 ticket_buy_and_outcome_visible_at_390x844_zero_scroll: {found}; document {height} px tall, {told} px with a message")
    b.passed(f"OP1 ticket_buy_and_outcome_visible_at_390x844_zero_scroll: the reference price, the outside price, the ticket, Buy BTC and its outcome line sit between the top bar and the bottom bar at scroll 0, also with a status message showing; the Trade view is {height} px tall, {told} px with the message, on an 844 px screen")
    page.set_viewport_size(DESKTOP)


def outside_shown(page):
    m = page.request.get("/v1/markets").json()
    o = m.get("outside")
    if not o or m.get("outside_reason", "absent") is not None:
        b.fail(f"OL1 the_outside_price_and_its_age_show_beside_the_reference: /v1/markets serves no fresh outside quote: {o!r}, {m.get('outside_reason', 'absent')!r}")
    whole, _, frac = o["price"].partition(".")
    return re.compile(rf"^Outside price {re.escape(whole)}\.{(frac + '00')[:2]} USDT, \d seconds? ago\.$")


def outside_price(page):
    line = page.locator("#p-outside")
    shown = []
    for size in (DESKTOP, TABLET, PHONE):
        page.set_viewport_size(size)
        b.show(page, "Trade")
        b.settled(page)
        top(page)
        expect(line).to_have_text(outside_shown(page))
        found = misplaced(page, ["#p-outside", "#p-reference .ref-price"])
        beside = page.evaluate("document.getElementById('p-outside').parentElement === document.getElementById('p-reference').parentElement")
        if found or not beside:
            b.fail(f"OL1 the_outside_price_and_its_age_show_beside_the_reference: at {size['width']}x{size['height']} {found}; in the reference's strip: {beside}")
        shown.append(f"{size['width']}x{size['height']}")
    page.set_viewport_size(DESKTOP)
    b.passed(f"OL1 the_outside_price_and_its_age_show_beside_the_reference: the strip says \"Outside price <price> USDT, <n> seconds ago.\" from /v1/markets outside, beside the reference and inside the viewport at scroll 0 at {', '.join(shown)}")

    markets = b.Switch(page, b.MARKETS)
    errors = []

    def threw(error):
        errors.append(error)

    page.on("pageerror", threw)

    def null_with(reason):
        def absent(body):
            body["outside"] = None
            body["outside_reason"] = reason
        return b.altered(absent)

    def neither(body):
        body.pop("outside", None)
        body.pop("outside_reason", None)

    cases = [(f"null with {reason}", null_with(reason), words) for reason, words in
             (("none", OUTSIDE_NONE), ("stale", OUTSIDE_OLD), ("clock", OUTSIDE_OLD), ("unusable", OUTSIDE_OLD))]
    cases += [("both fields absent", b.altered(neither), OUTSIDE_OLD), ("a failed read", lambda route: route.abort(), OUTSIDE_OLD)]
    for _, act, words in cases:
        markets.off()
        expect(line).to_have_text(outside_shown(page))
        markets.act = act
        expect(line).to_have_text(words)
    markets.off()
    expect(line).to_have_text(outside_shown(page))
    page.remove_listener("pageerror", threw)
    if errors:
        b.fail(f"OL2 no_fresh_outside_quote_is_said_in_words: the page threw {[str(e)[:200] for e in errors]}")
    b.settled(page)
    b.passed(f"OL2 no_fresh_outside_quote_is_said_in_words: from a fresh price each time, outside null with the reason none says \"{OUTSIDE_NONE}\"; with stale, clock or unusable, with both fields absent (an older exchange) and with /v1/markets failing, \"{OUTSIDE_OLD}\"; a fresh read shows the price again, and the page threw nothing")


def outside_ages_and_goes_stale(run, page):
    ctx, tab = run.context(viewport=DESKTOP, storage_state=page.context.storage_state())
    tab.clock.install()
    tab.clock.pause_at(tab.evaluate("Date.now()") / 1000 + 1)
    served, held = [], []

    def first_then_hold(route):
        if served:
            held.append(route)
            return
        answer = route.fetch()
        body = answer.json()
        read = body["reference"]["time"] if body.get("reference") else None
        if read is None:
            b.fail(f"OL3 the_outside_price_ages_from_its_request_and_goes_stale_beside_a_clear_reference: /v1/markets serves no reference: {body}")
        body["reference"] = {"price": "59000", "time": read}
        body["outside"] = {"price": "60000", "time": read, "age_ms": 3000}
        body["outside_reason"] = None
        served.append(read)
        tab.clock.run_for(4000)
        route.fulfill(response=answer, json=body)

    tab.route("**/v1/markets", first_then_hold)
    tab.goto("/")
    b.heading(tab, "Trading")
    line = tab.locator("#p-outside")
    reference = tab.get_by_label("Reference", exact=True)
    expect(reference).to_have_text(re.compile(r"^Reference price: 59000\.00 USDT, from "))
    expect(line).to_have_text("Outside price 60000.00 USDT, 7 seconds ago.")
    tab.clock.run_for(1001)
    expect(line).to_have_text("Outside price 60000.00 USDT, 8 seconds ago.")
    expect(reference).to_have_text(re.compile(r"^Reference price: 59000\.00 USDT, from "))
    tab.clock.run_for(1000)
    expect(line).to_have_text("Outside price 60000.00 USDT, 9 seconds ago.")
    tab.clock.run_for(1000)
    expect(line).to_have_text(OUTSIDE_OLD)
    for route in held:
        route.abort()
    run.close(ctx)
    b.passed(f"OL3 the_outside_price_ages_from_its_request_and_goes_stale_beside_a_clear_reference: in its own context on a paused clock, with a reference of 59000.00 and an outside mid of 60000.00 aged 3 s when answered and the answer arriving 4 s after the request left, both show and the line says 7, 8 and 9 seconds ago one second apart, then \"{OUTSIDE_OLD}\" at 10 s with no new read")


def operator_note(page):
    note = page.get_by_role("region", name="Operator test liquidity", exact=True)
    shown = []
    for size, view in ((DESKTOP, "Trade"), (TABLET, "Trade"), (PHONE, "Orders")):
        page.set_viewport_size(size)
        b.show(page, view)
        expect(page.locator("header #money")).to_have_text("TEST MONEY")
        expect(note).to_be_visible()
        expect(note.get_by_text(OPERATOR_NOTE, exact=True)).to_be_visible()
        if size is not PHONE:
            top(page)
            found = misplaced(page, ["#operator-note"])
            if found:
                b.fail(f"OL4 the_operator_note_shows_only_in_certification_mode: at {size['width']}x{size['height']} {found}")
        shown.append(f"{view} at {size['width']}x{size['height']}")
    page.set_viewport_size(DESKTOP)
    b.show(page, "Trade")
    markets = b.Switch(page, b.MARKETS)
    for change in (lambda m: m.pop("mode", None), lambda m: m.update(mode="")):
        markets.act = b.altered(change)
        expect(note).to_have_count(0)
        expect(page.get_by_text(OPERATOR_NOTE, exact=True)).to_have_count(0)
        markets.off()
        expect(note.get_by_text(OPERATOR_NOTE, exact=True)).to_be_visible()
    b.settled(page)
    b.passed(f"OL4 the_operator_note_shows_only_in_certification_mode: with /v1/markets saying certification the note says \"{OPERATOR_NOTE}\" on {', '.join(shown)}, wholly inside the viewport at scroll 0 at 1280x800 and 820x1180; with the mode missing or empty its text is not in the document (the mainnet page check shows it absent on a mainnet stack), and back once certification is read again")


def pending_across_views(run, page, opened):
    seen = {"history": True, "dropped": []}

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
            route.fulfill(status=200, headers={"Cache-Control": "no-store"}, json={"entries": [], "next": None})

    b.settled(page)
    start = len(run.requests)
    page.route(b.HISTORY, history_gate)
    page.route(DROP, drop)
    seen["history"] = False
    b.place(page, "buy", "91000.00", "0.0001")
    expect(b.status_line(page)).to_contain_text("outcome unknown")
    page.unroute(DROP)
    order = seen["dropped"][-1]["order"]
    link(page, "History").click()
    current(page, "History")
    link(page, "Account").click()
    current(page, "Account")
    seen["history"] = True
    expect(b.status_line(page)).to_contain_text(f"accepted as order {order}")
    current(page, "Account")
    link(page, "Trade").click()
    current(page, "Trade")
    expect(page.get_by_label("Order outcome", exact=True)).to_contain_text(f"accepted as order {order}")
    expect(b.open_rows(page, "91000.00")).to_have_count(1)
    expect(b.history_items(page, f"Order accepted: order {order},")).to_have_count(1)
    page.unroute(b.HISTORY)
    b.show(page, "Trade")
    sent = posts(run, start)
    if len(sent) != 1:
        b.fail(f"RC1 order_pending_while_changing_views_resolves_once: {len(sent)} POST /v1/orders, not one")
    b.passed(f"RC1 order_pending_while_changing_views_resolves_once: a buy whose answer was lost, with history reads answering nothing new, was found as order {order} by the reads that kept running while the Account view was shown; its outcome shows under Buy BTC on Trade, one History entry, one POST")


def cancel_all_asks(run, page):
    page.set_viewport_size(DESKTOP)
    b.show(page, "Trade")
    b.settled(page)
    rows = page.get_by_role("list", name="Open orders").get_by_role("listitem")
    n = rows.count()
    if n < 2:
        b.fail(f"CA1 cancel_all_asks_with_its_count_and_sends_once: only {n} open orders to cancel")
    before = len(deletes(run))
    ask = page.get_by_role("button", name="Cancel all…", exact=True)
    ask.click()
    expect(page.get_by_text(f"Cancel all {n} open orders?", exact=True)).to_be_visible()
    yes = page.get_by_role("button", name=f"Yes, cancel {n}", exact=True)
    expect(yes).to_be_visible()
    keep = page.get_by_role("button", name="Keep", exact=True)
    expect(keep).to_be_focused()
    page.wait_for_timeout(1000)
    if len(deletes(run)) != before:
        b.fail("CA1 cancel_all_asks_with_its_count_and_sends_once: Cancel all… sent a cancel before Yes")
    keep.click()
    expect(ask).to_be_visible()
    expect(ask).to_be_focused()
    expect(yes).to_have_count(0)
    page.wait_for_timeout(1000)
    expect(rows).to_have_count(n)
    if len(deletes(run)) != before:
        b.fail("CA1 cancel_all_asks_with_its_count_and_sends_once: Keep sent a cancel")
    b.write(page, ask)
    b.write(page, page.get_by_role("button", name=f"Yes, cancel {n}", exact=True))
    expect(b.status_line(page)).to_have_text(re.compile(r"^\d+ cancelled, \d+ queued until the batch outcome$"))
    expect(rows).to_have_count(0)
    expect(ask).to_be_visible()
    b.settled(page)
    if len(deletes(run)) != before + 1:
        b.fail(f"CA1 cancel_all_asks_with_its_count_and_sends_once: Yes sent {len(deletes(run)) - before} cancels, not one")
    b.passed(f"CA1 cancel_all_asks_with_its_count_and_sends_once: Cancel all… asks 'Cancel all {n} open orders?' inline with focus on Keep; Keep sends nothing and keeps the {n} orders; Yes, cancel {n} sends one DELETE and empties the list")


def lots_text(lots):
    return f"{lots // 10_000}.{lots % 10_000:04d}"


def most(side, q, balance, markets, ticks, cost=None):
    if side == "sell":
        lots = int(balance["btc_available"]) * q // 100 // 10_000
    else:
        budget = max(0, int(balance["usdt_available"]) - int(markets["taker_fee_micros"]))
        lots = budget * q // 100 // ticks
    cap = int(markets["max_lots"])
    if cost is not None and ticks:
        cap = min(cap, cost // ticks)
    return min(lots, cap)


QUICK = ((25, "25%"), (50, "50%"), (75, "75%"), (100, "Max"))


def quick_sizes(page):
    page.set_viewport_size(DESKTOP)
    b.show(page, "Trade")
    b.settled(page)
    balance = page.request.get("/v1/balance").json()
    markets = page.request.get("/v1/markets").json()
    expect(page.get_by_label("USDT available")).to_have_text(b.usdt(balance["usdt_available"]))
    expect(page.get_by_label("BTC available")).to_have_text(b.btc(balance["btc_available"]))
    size = page.get_by_label("Size")
    hint = page.locator("#size-hint")
    seen = []
    b.choose_side(page, "buy")
    page.get_by_label("Price").fill("95000.00")
    for q, words in QUICK:
        page.get_by_role("button", name=words, exact=True).click()
        want = lots_text(most("buy", q, balance, markets, 9_500_000))
        expect(size).to_have_value(want)
        seen.append(f"buy {words} {want}")
    b.choose_side(page, "sell")
    page.get_by_label("Price").fill("")
    for q, words in QUICK:
        page.get_by_role("button", name=words, exact=True).click()
        want = lots_text(most("sell", q, balance, markets, None))
        expect(size).to_have_value(want)
        seen.append(f"sell {words} {want}")
    b.choose_side(page, "buy")
    for typed in ("", "120000.00", "95000.005"):
        page.get_by_label("Price").fill(typed)
        size.fill("0.0003")
        page.get_by_role("button", name="25%", exact=True).click()
        expect(hint).to_have_text("Type a price to see the most you can buy.")
        expect(size).to_have_value("0.0003")
    markets_switch = b.Switch(page, b.MARKETS)
    balance_switch = b.Switch(page, "**/v1/balance")

    def capped(body):
        body["limits"]["cost"]["max"] = "50"

    markets_switch.act = b.altered(capped)
    page.get_by_label("Price").fill("100000.00")
    expect(page.get_by_label("Available to spend")).to_have_text(re.compile(r"At 100000\.00 USDT you can buy at most 0\.0005 BTC\.$"))
    for q, words in QUICK:
        page.get_by_role("button", name=words, exact=True).click()
        want = lots_text(most("buy", q, balance, markets, 10_000_000, cost=50_000_000))
        expect(size).to_have_value(want)
        seen.append(f"buy capped {words} {want}")
    markets_switch.off()

    def poor(body):
        body["usdt_available"] = "1000"
        body["btc_available"] = "0"

    balance_switch.act = b.altered(poor)
    expect(page.get_by_label("USDT available")).to_have_text("0.001000")
    size.fill("0.0003")
    page.get_by_role("button", name="Max", exact=True).click()
    expect(size).to_have_value("")
    expect(hint).to_have_text("Not enough USDT for 0.0001 BTC at this price.")
    b.choose_side(page, "sell")
    size.fill("0.0003")
    page.get_by_role("button", name="50%", exact=True).click()
    expect(size).to_have_value("")
    expect(hint).to_have_text("Not enough BTC for 0.0001 BTC.")
    balance_switch.off()
    expect(page.get_by_label("USDT available")).to_have_text(b.usdt(balance["usdt_available"]))
    b.choose_side(page, "buy")
    page.get_by_label("Price").fill("")
    size.fill("")
    page.unroute(b.MARKETS)
    page.unroute("**/v1/balance")
    b.passed(f"QS1 quick_sizes_follow_the_integer_formula: {'; '.join(seen)}; with no price, a price over the accepted buy edge or an off-tick price a buy's 25% leaves Size alone and asks for a price; 0 lots empties Size and says not enough USDT or BTC")


def ticket_words(page):
    b.show(page, "Trade")
    _, markets = reference_text(page)
    fee = b.usdt(markets["taker_fee_micros"])
    rule = f"Fee {fee} USDT, once, only if it fills in the batch it joins; fills in later batches are free."
    b.choose_side(page, "buy")
    page.get_by_label("Price").fill("95000.00")
    page.get_by_label("Size").fill("0.0001")
    expect(page.locator("#amount-label")).to_have_text("Pay if filled, before fees")
    expect(page.locator("#amount")).to_have_text("at most 9.500000 USDT")
    expect(page.locator("#fee-rule")).to_have_text(rule)
    expect(page.get_by_role("button", name="Buy BTC", exact=True)).to_be_visible()
    b.choose_side(page, "sell")
    expect(page.locator("#amount-label")).to_have_text("Receive if filled, before fees")
    expect(page.locator("#amount")).to_have_text("at least 9.500000 USDT")
    expect(page.locator("#fee-rule")).to_have_text(rule + " A sell's fee is never more than it receives.")
    expect(page.get_by_role("button", name="Sell BTC", exact=True)).to_be_visible()
    strip = page.locator(".strip")
    expect(strip).to_contain_text(f"{fee} USDT once per order, first batch only")
    b.passed(f"FE1 fee_rule_in_full_and_before_fees_on_the_amount: 95000.00 x 0.0001 shows 'at most 9.500000 USDT' to pay or 'at least 9.500000 USDT' to receive, before fees; the fee rule names {fee} USDT once, first batch only, with the sell cap on a sell; the strip says once per order, first batch only; the button says Buy BTC or Sell BTC")
    hint = page.locator("#tif-hint")
    expect(hint).to_be_hidden()
    b.choose_tif(page, "IOC")
    expect(hint).to_be_visible()
    expect(hint).to_have_text(IOC_HINT)
    b.choose_tif(page, "GTC")
    expect(hint).to_be_hidden()
    b.choose_side(page, "buy")
    page.get_by_label("Price").fill("")
    page.get_by_label("Size").fill("")
    b.passed("TF1 next_batch_only_explains_expiry: time in force is Good till cancelled or Next batch only; Next batch only shows that anything unfilled is cancelled after the next batch result, even a hold or no trade")


def reference_and_states(page):
    b.show(page, "Trade")
    ref, markets = reference_text(page)
    window_s = 3 * max(1000, int(markets["seal_interval_ms"])) / 1000
    state = page.get_by_label("Connection", exact=True)
    use = page.locator("#use-ref")
    expect(state).to_contain_text("Live")
    expect(state).to_contain_text(re.compile(r"updated \d\d:\d\d:\d\d UTC"))
    b.passed("LV1 live_after_a_fresh_markets_read: the bar says Live, updated HH:MM:SS UTC, after markets reads answer 200 with a reference")
    page.get_by_label("Price").fill("")
    expect(use).to_have_text(f"Use reference {ref} as my limit")
    use.click()
    expect(page.get_by_label("Price")).to_have_value(ref)
    expect(page.locator("#p-limit")).to_have_text("Your price is a limit: a buy can pay up to it, never more.")
    b.choose_side(page, "sell")
    expect(page.locator("#p-limit")).to_have_text("Your price is a limit: a sell can get down to it, never lower.")
    b.choose_side(page, "buy")
    page.get_by_label("Price").fill("")
    b.passed(f"UR1 use_reference_fills_a_limit: 'Use reference {ref} as my limit' fills Price with {ref} in one click, and the hint calls the price a limit, not a prediction")
    switch = b.Switch(page, b.MARKETS)
    switch.act = b.altered(lambda body: body.update(reference=None, accepted=None))
    expect(state).to_contain_text("No reference price")
    expect(use).to_be_disabled()
    expect(use).to_have_text("No reference to use")
    b.passed("LV3 no_reference_state: a markets answer with no reference shows No reference price in the bar and disables Use reference")
    switch.off()
    expect(state).to_contain_text("Live")
    held = []
    switch.act = held.append
    armed = time.monotonic()
    expect(state).to_contain_text("Prices not current", timeout=b.WAIT_MS)
    took = time.monotonic() - armed
    expect(use).to_be_disabled()
    expect(use).to_have_text("Reference not current")
    switch.off()
    for route in held:
        route.fallback()
    expect(state).to_contain_text("Live")
    expect(use).to_be_enabled()
    if took < window_s - 1.5 or took > window_s + 3:
        b.fail(f"LV2 prices_not_current_after_W: Prices not current showed {took:.1f} s after markets reads were held, not within W = {window_s:.1f} s of the last read")
    b.passed(f"LV2 prices_not_current_after_W: with markets reads held, Prices not current showed {took:.1f} s later (W = {window_s:.1f} s, reads every second) and Use reference was disabled; answers back, Live again")
    UR2 = "UR2 use_reference_disabled_when_stale_or_absent"
    b.passed(f"{UR2}: disabled with no reference and when prices are not current, enabled again when live")
    balance = b.Switch(page, "**/v1/balance")
    balance.act = lambda route: route.fulfill(status=503, headers={"Retry-After": "1", "Cache-Control": "no-store"},
                                              json={"code": "resuming", "message": "catching up"})
    expect(page.locator("#connection")).to_contain_text("temporarily unavailable")
    expect(state).to_have_text("Unavailable")
    expect(use).to_be_disabled()
    for view in ("Funds", "History", "Account"):
        b.show(page, view)
        expect(page.locator("#connection")).to_be_visible()
        expect(state).to_be_visible()
    b.show(page, "Trade")
    balance.off()
    expect(page.locator("#connection")).to_have_text("")
    expect(state).to_contain_text("Live")
    page.unroute(b.MARKETS)
    page.unroute("**/v1/balance")
    b.passed("LV4 outage_state_uses_1zg_words: a 503 resuming shows 1zg's temporarily unavailable line and Unavailable in the bar on every view, Use reference disabled; serving again, Live")


def focus_clear(page):
    page.set_viewport_size(PHONE)
    b.place(page, "buy", "90000.00", "0.0001")
    found, count, per = [], 0, {}
    for view in ("Trade", "Orders", "History", "Funds", "Account"):
        b.show(page, view)
        top(page)
        page.locator("body").click(position={"x": 200, "y": 1})
        seen = set()
        for _ in range(80):
            page.keyboard.press("Tab")
            got = page.evaluate(FOCUSED)
            if got is None:
                continue
            if got["inBar"]:
                if seen:
                    break
                continue
            key = got["what"]
            if key in seen:
                break
            seen.add(key)
            count += 1
            per[view] = per.get(view, 0) + 1
            if got["top"] < got["clearTop"] - 0.5 or got["bottom"] > got["clearBottom"] + 0.5:
                found.append(f"{view}: {key} at y {got['top']:.0f}-{got['bottom']:.0f}, clear {got['clearTop']:.0f}-{got['clearBottom']:.0f}")
    page.set_viewport_size(DESKTOP)
    b.cancel_all(page)
    b.show(page, "Trade")
    if found or not per.get("Trade") or not per.get("Account"):
        b.fail(f"OP3a focused_controls_clear_both_bars_at_390x844: {count} controls; {found}")
    b.passed(f"OP3a focused_controls_clear_both_bars_at_390x844: Tab reached {count} controls ({per}) over Trade, Orders, History, Funds and Account, and each focused one was below the top bar and above the bottom bar")


def clear(r):
    return r["top"] >= r["clearTop"] - 0.5 and r["bottom"] <= r["clearBottom"] + 0.5


def tab_to(page, start, sel, key):
    page.locator(start).focus()
    for _ in range(400):
        page.keyboard.press("Tab")
        got = page.evaluate(KEPT, sel)["active"]
        if got and got["key"] == key:
            return got
    b.fail(f"Tab from {start} never reached the {sel} entry {key}")


def focus_on(page, sel, key):
    page.locator(f'{sel} [data-receipt="{key}"]').focus()
    got = page.evaluate(KEPT, sel)["active"]
    if not got or got["key"] != key:
        b.fail(f"focusing the {sel} entry {key} left focus on {got and got['key']}")
    return got


def at(r):
    return f"y {r['top']:.1f}-{r['bottom']:.1f}, clear {r['clearTop']:.0f}-{r['clearBottom']:.0f}"


def unmoved(name, size, before, after, key):
    where = f"{size['width']}x{size['height']}"
    if after is None or after["key"] != key:
        b.fail(f"{name}: at {where} focus left {before['key']} for {after and after['key']}")
    if abs(after["top"] - before["top"]) > 1 or not clear(after):
        b.fail(f"{name}: at {where} the focused {key} moved from {at(before)} to {at(after)}")
    return where


def api_order(page, client_id):
    answer = page.request.post("/v1/orders", data=json.dumps({"client_id": client_id, "side": "buy", "price": 9_000_000, "lots": 1, "tif": "gtc"}),
                               headers={"Content-Type": "application/json", "Origin": b.BASE, "X-CSRF-Token": b.session(page)["csrf"]})
    if answer.status != 200:
        b.fail(f"POST /v1/orders answered {answer.status}: {answer.text()}")


def api_cancel(page, key):
    order = key.removeprefix("o:")
    answer = page.request.delete(f"/v1/orders/{order}", headers={"Origin": b.BASE, "X-CSRF-Token": b.session(page)["csrf"]})
    if answer.status != 200:
        b.fail(f"DELETE /v1/orders/{order} answered {answer.status}: {answer.text()}")


def orders_view(page, size):
    page.set_viewport_size(size)
    b.show(page, "Orders" if size is PHONE else "Trade")
    b.settled(page)
    page.evaluate("for (const c of document.querySelectorAll('.col')) c.scrollTop = 0")
    top(page)
    return page.evaluate(KEPT, "#open-orders")["rows"]


def focus_kept(page):
    count = page.locator("#orders-count")
    for i in range(24):
        api_order(page, 49_800 + i)
    expect(count).to_have_text("24")
    name = "OP3b a_focused_open_order_keeps_its_place_when_an_order_above_it_goes"
    done = []
    for size in (PHONE, DESKTOP):
        rows = orders_view(page, size)
        last = rows[-1]
        before = focus_on(page, "#open-orders", last["key"])
        first = page.evaluate(KEPT, "#open-orders")["rows"][0]
        if first["bottom"] > first["clearTop"] + 0.5 or not clear(before):
            b.fail(f"{name}: at {size} focusing the last Receipt left the first order at {at(first)} and the last at {at(before)}; the first must be scrolled out above")
        n = count.inner_text()
        api_cancel(page, first["key"])
        expect(count).to_have_text(str(int(n) - 1))
        done.append(unmoved(name, size, before, page.evaluate(KEPT, "#open-orders")["active"], last["key"]))
    b.passed(f"{name}: at {' and '.join(done)} focusing the last open order's Receipt scrolled the first order out above; cancelling that first order through the API left focus on the same Receipt at the same height, inside the clear area")

    name = "OP3c when_a_focused_open_order_goes_focus_moves_to_the_order_now_in_its_place"
    done = []
    for size in (PHONE, DESKTOP):
        rows = orders_view(page, size)
        inside = [i for i, r in enumerate(rows[:-1]) if clear(r)]
        if not inside:
            b.fail(f"{name}: at {size} no open order but the last has its Receipt inside the clear area")
        gone, held = rows[inside[-1]], rows[inside[-1] + 1]
        before = focus_on(page, "#open-orders", gone["key"])
        n = count.inner_text()
        api_cancel(page, gone["key"])
        expect(count).to_have_text(str(int(n) - 1))
        done.append(unmoved(name, size, before, page.evaluate(KEPT, "#open-orders")["active"], held["key"]))
    b.passed(f"{name}: at {' and '.join(done)} cancelling the focused order through the API moved focus to the next order's Receipt, which took its place inside the clear area")

    name = "OP3e a_focused_cancel_button_keeps_focus_across_redraws_and_enter_cancels_its_own_order"
    done = []
    for size in (PHONE, DESKTOP):
        rows = orders_view(page, size)
        inside = [r for r in rows if clear(r)]
        if not inside:
            b.fail(f"{name}: at {size} no open order has its Receipt inside the clear area")
        order = inside[0]["key"].removeprefix("o:")
        label = f"Cancel order {order}"
        page.locator(f'#open-orders button[aria-label="{label}"]').focus()
        if page.evaluate(ACTIVE_LABEL) != label:
            b.fail(f"{name}: at {size} focusing {label} left focus on {page.evaluate(ACTIVE_LABEL)!r}")
        redraws = page.evaluate(REDRAWS, [2, b.WAIT_MS])
        if page.evaluate(ACTIVE_LABEL) != label:
            b.fail(f"{name}: at {size} after {redraws} redraws of Open orders focus left {label} for {page.evaluate(ACTIVE_LABEL)!r}")
        others = {r["key"] for r in page.evaluate(KEPT, "#open-orders")["rows"]} - {f"o:{order}"}
        n = count.inner_text()
        page.keyboard.press("Enter")
        expect(count).to_have_text(str(int(n) - 1))
        expect(b.status_line(page)).to_contain_text(f"order {order} cancelled")
        left = {r["key"] for r in page.evaluate(KEPT, "#open-orders")["rows"]}
        if left != others:
            b.fail(f"{name}: at {size} Enter on {label} left orders {sorted(left)}, not every other order {sorted(others)}")
        done.append(f"{size['width']}x{size['height']}")
    b.passed(f"{name}: at {' and '.join(done)} a focused Cancel button kept focus across two redraws of Open orders, and Enter then cancelled that order and no other")

    name = "OP3f a_focused_cancel_follows_its_order_and_never_lands_on_another_orders_cancel"
    done = []
    for size in (PHONE, DESKTOP):
        rows = orders_view(page, size)
        inside = [i for i, r in enumerate(rows) if clear(r) and i > 0 and i + 1 < len(rows)]
        if not inside:
            b.fail(f"{name}: at {size} no open order with one above and one below has its Receipt inside the clear area")
        i = inside[0]
        order = rows[i]["key"].removeprefix("o:")
        label = f"Cancel order {order}"
        page.locator(f'#open-orders button[aria-label="{label}"]').focus()
        n = count.inner_text()
        api_cancel(page, rows[i - 1]["key"])
        expect(count).to_have_text(str(int(n) - 1))
        moved = [r["key"] for r in page.evaluate(KEPT, "#open-orders")["rows"]].index(f"o:{order}")
        if moved != i - 1 or page.evaluate(ACTIVE_LABEL) != label:
            b.fail(f"{name}: at {size} after the order above went, order {order} is at row {moved} (was {i}) and focus is on {page.evaluate(ACTIVE_LABEL)!r}, not {label}")
        placed = page.evaluate(KEPT, "#open-orders")["rows"][moved + 1]["key"]
        n = count.inner_text()
        api_cancel(page, f"o:{order}")
        expect(count).to_have_text(str(int(n) - 1))
        if page.evaluate(KEPT, "#open-orders")["rows"][moved]["key"] != placed:
            b.fail(f"{name}: at {size} order {placed} did not take the place of the cancelled order {order}")
        active = page.evaluate(ACTIVE_LABEL) or ""
        heading = page.evaluate("() => document.activeElement && document.activeElement.id")
        if active.startswith("Cancel order") or heading != "h-c-orders":
            b.fail(f"{name}: at {size} when order {order} went, focus moved to {active or heading!r}, not the Open orders heading")
        before = {r["key"] for r in page.evaluate(KEPT, "#open-orders")["rows"]}
        n = count.inner_text()
        page.keyboard.press("Enter")
        page.evaluate(REDRAWS, [2, b.WAIT_MS])
        after = {r["key"] for r in page.evaluate(KEPT, "#open-orders")["rows"]}
        if count.inner_text() != n or after != before:
            b.fail(f"{name}: at {size} Enter after order {order} went changed the open orders from {sorted(before)} to {sorted(after)}")
        done.append(f"{size['width']}x{size['height']}")
    b.passed(f"{name}: at {' and '.join(done)} a focused Cancel kept focus when its order moved up a row; when its order went, focus moved to the Open orders heading, not the next order's Cancel, and Enter cancelled nothing")

    name = "OP3d a_focused_history_entry_keeps_its_place_when_a_record_arrives"
    done = []
    history_count = page.locator("#history-count")
    for i, size in enumerate((PHONE, DESKTOP)):
        page.set_viewport_size(size)
        b.show(page, "History")
        b.settled(page)
        top(page)
        rows = page.evaluate(KEPT, "#history-list")["rows"]
        inside = [r for r in rows if clear(r)]
        if not inside or len(inside) == len(rows):
            b.fail(f"{name}: at {size} {len(inside)} of {len(rows)} History entries are inside the clear area; some must be and some below it")
        before = tab_to(page, "#history-search", "#history-list", inside[-1]["key"])
        n = history_count.inner_text()
        api_order(page, 49_900 + i)
        expect(history_count).not_to_have_text(n)
        done.append(unmoved(name, size, before, page.evaluate(KEPT, "#history-list")["active"], inside[-1]["key"]))
    page.set_viewport_size(DESKTOP)
    b.cancel_all(page)
    b.show(page, "Trade")
    b.passed(f"{name}: at {' and '.join(done)} Tab to the lowest History entry inside the clear area, then an order placed through the API: when the History count changed the same entry kept focus at the same height, inside the clear area")


def reflow(page):
    found = []
    for size, views in ((NARROW, ("Trade", "Orders", "History", "Funds", "Account")),):
        page.set_viewport_size(size)
        for view in views:
            b.show(page, view)
            over = page.evaluate("document.documentElement.scrollWidth - innerWidth")
            if over > 0:
                found.append(f"{view} scrolls sideways by {over} px")
    page.set_viewport_size(DESKTOP)
    b.show(page, "Trade")
    if found:
        b.fail(f"OP4a every_view_reflows_at_320px: {found}")
    b.passed("OP4a every_view_reflows_at_320px: Trade, Orders, History, Funds and Account have no sideways scroll at 320 px")


def gaps(page, where, least):
    n, found = page.evaluate(GAPS, least)
    return n, [f"{where}: {f}" for f in found]


def form_token(page):
    return page.evaluate("parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--space-1')) * parseFloat(getComputedStyle(document.documentElement).fontSize)")


def labels_clear(page):
    least = form_token(page)
    page.set_viewport_size(DESKTOP)
    found, counted = [], {}
    for scheme in ("light", "dark"):
        page.emulate_media(color_scheme=scheme)
        for view in ("Account", "Funds"):
            b.show(page, view)
            n, bad = gaps(page, f"{scheme} {view}", least)
            counted[view] = n
            found += bad
        b.show(page, "Account")
        b.write(page, page.get_by_role("button", name="Change password", exact=True))
        b.heading(page, "Change password")
        n, bad = gaps(page, f"{scheme} Change password", least)
        counted["Change password"] = n
        found += bad
        b.write(page, page.get_by_role("button", name="Back to trading", exact=True))
        b.heading(page, "Trading")
    page.emulate_media(color_scheme="no-override")
    b.show(page, "Trade")
    if found or not counted["Account"] or not counted["Change password"]:
        b.fail(f"FL1 labels_keep_clear_of_their_fields: {counted}; {found}")
    b.passed(f"FL1 labels_keep_clear_of_their_fields: every visible label on Account, Funds and Change password is at least {least:.0f} px (the --space-1 form token) from its field, in light and dark; labels measured {counted}")
    b.show(page, "Account")
    expect(page.get_by_text("No API keys yet.", exact=False)).to_be_visible()
    expect(page.get_by_role("table", name="API keys")).to_be_hidden()
    b.show(page, "Trade")
    b.passed("KE1 an_empty_key_list_says_so: with no keys the Account view says No API keys yet. instead of bare column headers")


def wordmark_clear(page):
    found = []
    for size in (PHONE, NARROW):
        page.set_viewport_size(size)
        b.place(page, "buy", "90000.00", "0.0001")
        expect(b.status_line(page)).to_contain_text("accepted as order")
        found += [f"{size['width']} px Trade: {f}" for f in page.evaluate(WORDMARK)]
        b.show(page, "Funds")
        b.write(page, page.get_by_role("button", name="Claim faucet"))
        expect(b.status_line(page)).not_to_have_text("")
        found += [f"{size['width']} px Funds: {f}" for f in page.evaluate(WORDMARK)]
    page.set_viewport_size(DESKTOP)
    b.cancel_all(page)
    b.settled(page)
    if found:
        b.fail(f"WM1 status_message_never_covers_the_wordmark: {found[:8]}")
    b.passed("WM1 status_message_never_covers_the_wordmark: with a status message showing on Trade and Funds at 390x844 and 320 wide, the wordmark stays inside the header, no other element overlaps it, and it is the top element at 15 points across it")


def message_cleared(page):
    page.set_viewport_size(DESKTOP)
    b.place(page, "buy", "90000.00", "0.0001")
    expect(b.status_line(page)).to_contain_text("accepted as order")
    b.settled(page)
    b.show(page, "Account")
    expect(b.status_line(page)).to_have_text("")
    b.cancel_all(page)
    expect(b.status_line(page)).to_contain_text("cancelled")
    b.settled(page)
    b.show(page, "History")
    expect(b.status_line(page)).to_have_text("")
    b.show(page, "Trade")
    b.passed("SM1 a_status_message_is_cleared_on_view_change: 'accepted as order' from Trade is gone once Account shows, and the cancel's words once History shows")


def fits_while_unavailable(page):
    page.set_viewport_size(DESKTOP)
    b.show(page, "Trade")
    top(page)
    balance = b.Switch(page, "**/v1/balance")
    balance.act = lambda route: route.fulfill(status=503, headers={"Retry-After": "1", "Cache-Control": "no-store"},
                                              json={"code": "resuming", "message": "catching up"})
    expect(page.locator("#connection")).to_contain_text("temporarily unavailable")
    expect(page.get_by_label("Connection", exact=True)).to_have_text("Unavailable")
    found = misplaced(page, ["#go", "#order-outcome"])
    scrolled = page.evaluate("scrollY")
    balance.off()
    page.unroute("**/v1/balance")
    expect(page.locator("#connection")).to_have_text("")
    if found or scrolled:
        b.fail(f"OU1 trade_fits_1280x800_while_unavailable: {found}; scrollY {scrolled}")
    b.passed("OU1 trade_fits_1280x800_while_unavailable: with the unavailable band showing at 1280x800 and scroll 0, Buy BTC and the outcome line under it are inside the viewport and inside their column")


FRONT_HEAD = "Everyone in a batch gets one price"
FRONT_FACTS = {"test": "Test money It has no value, and trying it is free.", "faucet": "After sign-up Claim test funds, then place orders.",
               "api": "API Read the market and trade from your own code. API documentation",
               **{mode: f"Sign-up {words}" for mode, words in b.SIGN_UP_FACTS.items()}}
SIGN_UP_UNKNOWN = "Sign-up can be limited to invited addresses. If you were invited, use that exact address."
GONE = object()
FRONT_NEVER = ["test money", "test funds", "faucet", "no value", "free"]
FRONT_TIME = "2026-12-28T08:33:57.550866Z"
FRONT_POLL_MS = 5000
FRONT_LINE = "Reference price from 08:33:57 UTC."
FRONT_PARTS = ("#front-pitch", "#front-price", "#front-note", "#p-outside", "#front-state span", "#front-facts strong", "#front-facts span", "#front-facts a")
FRONT_TABS = ["email", "password", "Sign in", "Create an account", "try-guest", "See the challenge",
              "API documentation", "Send feedback", "About this test"]
FORM = ["#email", "#password", "#app button[type=submit]", "#app section > button"]
FRONT_PLACES = """
() => ["#email", "#password", "#app button[type=submit]", "#app section > button", "#front-price", "#front-note", "#p-outside"]
  .map((s) => { const r = document.querySelector(s).getBoundingClientRect(); return [s, r.x, r.y, r.height]; })
"""


def front_answer(**changes):
    status, body = b.asked("GET", "/v1/markets")
    if status != 200:
        b.fail(f"/v1/markets answered {status}: {body}")
    body.update(mode="certification", faucet=True, sign_up="invited", seal_interval_ms=500, reference={"price": "47967.76", "time": FRONT_TIME},
                outside={"price": "47990.5", "time": FRONT_TIME, "age_ms": 3000}, outside_reason=None)
    body.update(changes)
    body = {k: v for k, v in body.items() if v is not GONE}
    return lambda route: route.fulfill(status=200, headers={"Cache-Control": "no-store"}, json=body)


def front_down(route):
    route.fulfill(status=503, headers={"Retry-After": "1", "Cache-Control": "no-store"}, json={"code": "stopped", "message": "stand-in stopped"})


def front_page(run, act, paused=False, **options):
    ctx, page = run.context(**{"viewport": DESKTOP, **options})
    if paused:
        page.clock.install()
        page.clock.pause_at(page.evaluate("Date.now()") / 1000 + 1)
    page.reads = []

    def answer(route):
        page.reads.append(route)
        page.act(route)

    page.act = act
    page.route("**/v1/markets", answer)
    page.goto("/")
    b.heading(page, "Sign in")
    return ctx, page


def front_says(page, state, price, note, outside):
    for sel, text in (("#front-state", state), ("#front-price", price), ("#front-note", note), ("#p-outside", outside)):
        expect(page.locator(sel)).to_have_text(text)


def front_live_price(run):
    ctx, page = run.context(viewport=DESKTOP)
    start = len(run.requests)
    page.goto("/")
    b.heading(page, "Sign in")
    b.heading(page, FRONT_HEAD)
    ref, markets = reference_text(page)
    front_says(page, "Live", f"{ref} USDT", re.compile(r"^Reference price from \d\d:\d\d:\d\d UTC\.$"), outside_shown(page))
    ms = markets["seal_interval_ms"]
    pace = {500: "twice a second", 1000: "once a second"}.get(ms, f"every {ms / 1000:g} seconds")
    expect(page.locator("#front-pitch")).to_have_text(f"FbatchEx collects BTC/USDT orders and matches them together, {pace}.")
    read = {r.url.removeprefix(b.BASE) for r in run.requests[start:] if "/v1/" in r.url and not r.url.endswith("/v1/page-error")}
    if read != {"/v1/markets", "/v1/leaderboard?period=week&limit=5"}:
        b.fail(f"a signed-out visitor's page read {sorted(read)}")
    run.close(ctx)


def front_refreshes(run):
    ctx, page = front_page(run, front_answer(), paused=True)
    front_says(page, "Live", "47967.76 USDT", FRONT_LINE, "Outside price 47990.50 USDT, 3 seconds ago.")
    expect(page.locator("#front-pitch")).to_have_text("FbatchEx collects BTC/USDT orders and matches them together, twice a second.")
    page.act = front_answer(reference={"price": "48100", "time": FRONT_TIME})
    before = len(page.reads)
    page.clock.run_for(FRONT_POLL_MS - 1)
    expect(page.locator("#p-outside")).to_have_text("Outside price 47990.50 USDT, 7 seconds ago.")
    if len(page.reads) != before:
        b.fail(f"the page read /v1/markets {len(page.reads) - before} times inside {FRONT_POLL_MS} ms of a good answer")
    page.clock.run_for(1)
    front_says(page, "Live", "48100.00 USDT", FRONT_LINE, "Outside price 47990.50 USDT, 3 seconds ago.")
    page.get_by_role("button", name="Create an account").click()
    b.heading(page, "Sign up")
    before = len(page.reads)
    page.clock.run_for(4 * FRONT_POLL_MS)
    page.evaluate("0")
    if len(page.reads) != before:
        b.fail(f"the Sign up screen read /v1/markets {len(page.reads) - before} times")
    page.get_by_role("button", name="I already have an account").click()
    page.clock.run_for(1)
    front_says(page, "Live", "48100.00 USDT", FRONT_LINE, "Outside price 47990.50 USDT, 3 seconds ago.")
    if len(page.reads) != before + 1:
        b.fail(f"coming back to Sign in read /v1/markets {len(page.reads) - before} times, not once")
    run.close(ctx)


def front_old_or_missing(run):
    ctx, page = front_page(run, front_answer(reference=None, accepted=None, outside=None, outside_reason="none"), paused=True)
    front_says(page, "No reference price", "—", "No reference price now, so orders are refused.", OUTSIDE_NONE)
    page.act = front_answer()
    page.clock.run_for(FRONT_POLL_MS)
    front_says(page, "Live", "47967.76 USDT", FRONT_LINE, "Outside price 47990.50 USDT, 3 seconds ago.")
    held = []
    page.act = held.append
    page.clock.run_for(2 * FRONT_POLL_MS)
    front_says(page, "Prices not current", "47967.76 USDT", re.compile(r"^Reference price, out of date since \d\d:\d\d:\d\d UTC\.$"), OUTSIDE_OLD)
    page.act = front_answer()
    for route in held:
        page.act(route)
    front_says(page, "Live", "47967.76 USDT", FRONT_LINE, "Outside price 47990.50 USDT, 8 seconds ago.")
    run.close(ctx)


def front_unavailable(run):
    for size in (DESKTOP, PHONE):
        boot, held = iter([front_down]), []
        ctx, page = front_page(run, lambda route: next(boot, held.append)(route), paused=True, viewport=size)
        page.clock.run_for(1)
        front_says(page, "Reading prices", "—", "Reference price: not read yet.", OUTSIDE_OLD)
        page.act = front_down
        for route in held:
            front_down(route)
        front_says(page, "Unavailable", "—", "Not answering now. This page keeps trying.", OUTSIDE_OLD)
        expect(page.locator("#front-pitch")).to_have_text("FbatchEx collects BTC/USDT orders and matches them together in batches.")
        expect(page.locator("header #money")).to_be_hidden()
        expect(page.locator("#connection")).to_have_text("")
        expect(page.get_by_role("button", name="Sign in", exact=True)).to_be_enabled()
        before = page.evaluate(FRONT_PLACES)
        page.act = front_answer()
        page.clock.run_for(FRONT_POLL_MS)
        front_says(page, "Live", "47967.76 USDT", FRONT_LINE, "Outside price 47990.50 USDT, 3 seconds ago.")
        after = page.evaluate(FRONT_PLACES)
        if before != after:
            b.fail(f"at {size['width']}x{size['height']} the form or a price line moved when the price arrived: {before} then {after}")
        run.close(ctx)


def facts_are(page, facts, name):
    items = page.get_by_role("list", name="Good to know", exact=True).get_by_role("listitem")
    expect(items).to_have_count(len(facts))
    got = [" ".join(t.split()) for t in items.all_inner_texts()]
    if got != [FRONT_FACTS[f] for f in facts]:
        b.fail(f"with {name} the facts are {got}")


def front_facts(run):
    cases = [("certification", {}, ("test", "invited", "faucet", "api"), "TEST MONEY"),
             ("a closed faucet", {"faucet": False}, ("test", "invited", "api"), "TEST MONEY"),
             ("open sign-up", {"sign_up": "open"}, ("test", "open", "faucet", "api"), "TEST MONEY"),
             ("no word on sign-up", {"sign_up": GONE}, ("test", "faucet", "api"), "TEST MONEY"),
             ("an unknown word on sign-up", {"sign_up": "waitlist"}, ("test", "faucet", "api"), "TEST MONEY"),
             ("mainnet", {"mode": "mainnet"}, ("api",), "REAL MONEY"), ("an empty mode", {"mode": ""}, ("api",), "")]
    for name, changes, facts, pill in cases:
        ctx, page = front_page(run, front_answer(**changes))
        facts_are(page, facts, name)
        expect(page.locator("header #money")).to_have_text(pill)
        found = [w for w in FRONT_NEVER if w in page.locator("body").inner_text().lower()]
        if facts == ("api",) and found:
            b.fail(f"with {name} the signed-out page says {found}")
        page.get_by_role("button", name="Create an account").click()
        b.heading(page, "Sign up")
        b.sign_up_line(page, b.SIGN_UP_LINES.get(changes.get("sign_up", "invited"), SIGN_UP_UNKNOWN))
        run.close(ctx)


def front_sign_up_closes(run):
    ctx, page = front_page(run, front_answer(sign_up="open"), paused=True)
    held = []
    page.act = held.append
    page.clock.run_for(FRONT_POLL_MS)
    facts_are(page, ("test", "open", "faucet", "api"), "open sign-up and the next read held")
    page.act = front_answer()
    for route in held:
        page.act(route)
    expect(page.get_by_text("By invitation for now.")).to_be_visible()
    facts_are(page, ("test", "invited", "faucet", "api"), "sign-up closed since")
    if len(page.reads) != 2:
        b.fail(f"the page read /v1/markets {len(page.reads)} times, not once at its start and once after {FRONT_POLL_MS} ms")
    run.close(ctx)


def front_first_screen(run):
    for size in (DESKTOP, PHONE):
        ctx, page = front_page(run, front_answer(), viewport=size)
        found = misplaced(page, [*FORM, "#front-pitch", "#front-price", "#p-outside"])
        if found or page.evaluate("scrollY"):
            b.fail(f"at {size['width']}x{size['height']} not in the first screen: {found}")
        about, email = page.locator("#p-outside").bounding_box(), page.locator("#email").bounding_box()
        beside = email["x"] >= about["x"] + about["width"]
        if beside != (size is DESKTOP):
            b.fail(f"at {size['width']}x{size['height']} the form is at {email} and the price at {about}")
        for width in (size["width"], NARROW["width"]):
            page.set_viewport_size({**size, "width": width})
            if b.sideways(page) > 0:
                b.fail(f"the signed-out page scrolls sideways by {b.sideways(page)} px at {width} px")
        run.close(ctx)


def front_order(run):
    ctx, page = front_page(run, front_answer())
    page.locator("body").click(position={"x": 1, "y": 1})
    tabs = []
    for _ in FRONT_TABS:
        page.keyboard.press("Tab")
        tabs.append(page.evaluate("document.activeElement.id || document.activeElement.textContent"))
    heads = page.locator("main h2, main h3").evaluate_all(
        "(headings) => headings.filter(h => !h.closest('[data-challenge-scores]')).map(h => h.textContent)"
    )
    spoken = page.locator("main [aria-live], main [role=status]").count()
    if tabs != FRONT_TABS or heads != [FRONT_HEAD, "BTC/USDT", "Sign in", "Beat the bot"] or spoken:
        b.fail(f"Tab reaches {tabs}; the headings read {heads}; {spoken} live regions")
    run.close(ctx)


def front_contrast(run):
    c = b.Contrast()
    for scheme in ("light", "dark"):
        for state, act, words in (("live", front_answer(), "Live"), ("unavailable", front_down, "Unavailable")):
            ctx, page = front_page(run, act, color_scheme=scheme)
            expect(page.locator("#front-state")).to_have_text(words)
            c.measure(page, scheme, state, FRONT_PARTS)
            c.focus(page, scheme, state, len(FRONT_TABS))
            run.close(ctx)
    if c.problems:
        b.fail(f"{c.problems[:12]}")


AGENT_TELL = "Read https://pilot.fbatchex.com/skill.md and trade on FbatchEx (test money only)."
AGENT_CURL = "curl -fsS -X POST https://pilot.fbatchex.com/v1/guest"


def front_sign_in_waits_for_session(run):
    ctx, page = run.context()
    who = "**/auth/sessions/whoami"
    held = []
    page.route(who, lambda route: held.append(route))
    with page.expect_request(who):
        page.goto("/#account")
    expect(page.locator("#front-agent-text")).to_have_text(AGENT_TELL)
    exposed = page.get_by_role("heading", name="Sign in", exact=True).count()
    panel = page.locator("#front-sign-in")
    visible = panel.is_visible()
    has_sign_in_heading = panel.locator("h2").inner_text().strip() == "Sign in"
    for route in held:
        route.continue_()
    if exposed:
        b.fail("Sign in is exposed while the session check is pending and the form is inert")
    if visible or has_sign_in_heading:
        b.fail("The front page shows the sign-in form or emits its heading while the session check is pending")
    b.heading(page, "Sign in")
    if page.url != b.BASE + "/":
        b.fail(f"the ready sign-in form still has {page.url}")
    page.locator("body").click(position={"x": 1, "y": 1})
    page.keyboard.press("Tab")
    expect(page.get_by_label("Email", exact=True)).to_be_focused()
    run.close(ctx)


def front_agent_block(run):
    for size in (NARROW, PHONE, TABLET, DESKTOP):
        ctx, page = front_page(run, front_answer(), paused=True, viewport={**size})
        ctx.grant_permissions(["clipboard-read", "clipboard-write"])
        block = page.locator(".front-agent")
        expect(block).to_be_visible()
        expect(page.locator("#front-agent-text")).to_have_text(AGENT_TELL)
        expect(page.locator("#front-agent-curl")).to_have_text(AGENT_CURL)
        expect(block).to_contain_text("test money")
        expect(block.get_by_role("link", name="Guide for agents")).to_have_attribute("href", "/agents/?ref=front-agent")
        before = block.bounding_box()
        page.clock.run_for(FRONT_POLL_MS)
        expect(page.locator("#front-state")).to_have_text("Live")
        after = block.bounding_box()
        if before != after:
            b.fail(f"at {size['width']} px the agent block moved from {before} to {after} when the price arrived")
        email = page.locator("#email").bounding_box()
        if email["y"] >= before["y"]:
            b.fail(f"at {size['width']} px the agent block at {before} is above the sign-in form at {email}")
        if b.sideways(page) > 0:
            b.fail(f"at {size['width']} px the agent block makes the page scroll sideways by {b.sideways(page)} px")
        seen = len(page.reads)
        page.get_by_role("button", name="Copy the text for your agent").click()
        expect(page.locator("#front-agent-copy")).to_have_text("Copied")
        if page.evaluate("navigator.clipboard.readText()") != AGENT_TELL:
            b.fail(f"at {size['width']} px the copy button did not copy the text for the agent")
        if len(page.reads) != seen:
            b.fail(f"at {size['width']} px copying read /v1/markets again")
        run.close(ctx)
    ctx, page = front_page(run, front_answer(), paused=True)
    reads = len(page.reads)
    if reads > 1:
        b.fail(f"the signed-out page read /v1/markets {reads} times before the first poll")
    run.close(ctx)


def static_pages_say_how_to_enter(run):
    ctx, page = run.context(**{"viewport": DESKTOP})
    for path, ident, ref in (("/challenge/", "challenge-enter", "challenge-enter"), ("/leaderboard/", "lb-enter", "leaderboard-enter")):
        html = page.request.get(path).text()
        line = re.search(rf'<p id="{ident}">(.*?)</p>', html, re.S)
        if not line or AGENT_CURL not in line[1] or "one fill" not in line[1] or "test money" not in line[1] or f"/agents/?ref={ref}" not in line[1]:
            b.fail(f"{path} does not carry the one-line way to enter: {line and line[1][:200]}")
    terms = page.request.get("/terms/").text()
    if "<script" in terms:
        b.fail("the terms page carries a script")
    run.close(ctx)


FRONT = [
    ("FD1 a_signed_out_visitor_sees_the_live_price_and_its_age_from_markets", front_live_price),
    ("FD2 the_signed_out_price_refreshes_every_5_seconds_and_stops_when_the_screen_goes", front_refreshes),
    ("FD3 an_old_or_missing_price_is_said_to_be_so", front_old_or_missing),
    ("FD4 an_unavailable_exchange_is_said_to_be_so_and_nothing_in_the_form_moves_when_the_price_arrives", front_unavailable),
    ("FD5 test_money_facts_show_only_in_certification_mode", front_facts),
    ("FD6 the_form_and_the_price_are_in_the_first_screen_with_no_sideways_scroll", front_first_screen),
    ("FD7 tab_reaches_the_form_first_and_headings_read_in_order", front_order),
    ("FD8 the_front_door_meets_wcag_aa_in_both_themes", front_contrast),
    ("FD9 sign_up_closed_since_is_said_after_the_next_read_with_no_reload", front_sign_up_closes),
    ("FD10 the_front_page_tells_an_agent_what_to_paste_with_a_copy_button_and_the_one_line_curl_at_320_390_820_and_1280_px", front_agent_block),
    ("FD11 the_challenge_and_leaderboard_pages_say_in_one_line_how_a_bot_enters_and_the_terms_page_has_no_script", static_pages_say_how_to_enter),
    ("FD12 the_agent_instruction_is_visible_while_sign_in_waits_for_the_session", front_sign_in_waits_for_session),
]


def front_door(run):
    failed = []
    for name, check in FRONT:
        try:
            check(run)
        except (SystemExit, Exception) as e:
            failed.append(name)
            print(f"FAIL: {name}: {type(e).__name__}: {str(e)[:600]}", flush=True)
            continue
        b.passed(name)
    if failed:
        b.fail(f"{len(failed)} front door checks failed: {failed}")


SITE_PRIMARY = [("Trade", "/"), ("Leaderboard", "/leaderboard/"), ("Agent league", "/agents/"),
                ("Challenge", "/challenge/"), ("Market", "/market/"), ("History", "/#history"),
                ("API and agents", "/docs/"), ("Help", "/terms/")]
SITE_API = [("Python quickstart", "/docs/quickstart/"), ("OpenAPI description", "/openapi.json"), ("API index", "/api-index.json"), ("Summary for AI agents", "/llms.txt"), ("MCP server", "https://github.com/rahulgurjar1983/fbx-exchange/tree/main/mcp"), ("Build log", "/log/")]
SITE_VIEWS = {"trade", "orders", "history", "funds", "account"}
SITE_TAGS = {"Market", "Trading", "Account", "Keys and session", "Health", "Funds (not offered)"}
SITE_REACHED = {
    "the Trade, Orders, History, Funds and Account views": ["/", "/#history"],
    "the Leaderboard page": ["/leaderboard/"],
    "the challenge page": ["/challenge/"],
    "public market data (trades, candles, book)": ["/market/"],
    "the API index": ["/api-index.json"],
    "the API docs": ["/docs/"],
    "the Python quickstart": ["/docs/quickstart/"],
    "the API description": ["/openapi.json"],
    "the agent page": ["/agents/"],
    "the summary for AI agents": ["/llms.txt"],
    "the MCP server": ["https://github.com/rahulgurjar1983/fbx-exchange/tree/main/mcp"],
    "the build log": ["/log/"],
    "the terms, feedback and what test money is": ["/terms/"],
}
NO_SIDEWAYS = "() => document.documentElement.scrollWidth - document.documentElement.clientWidth"


def site_nav_at(page, size, state):
    page.set_viewport_size(size)
    page.wait_for_timeout(100)
    inline = size["width"] >= 1024 and state == "signed out"
    if inline:
        nav = page.get_by_role("navigation", name="Site", exact=True)
    else:
        menu = page.locator("details.sitemenu")
        if not menu.evaluate("d => d.open"):
            menu.locator("summary").click()
        nav = page.get_by_role("navigation", name="Site menu", exact=True)
    expect(nav).to_be_visible()
    expect(nav.get_by_role("link", name="Challenge", exact=True)).to_be_visible()
    rows = header_links(page, nav)
    found = []
    seen = [(text, href) for text, href, _, _ in rows]
    want = SITE_PRIMARY if inline else SITE_PRIMARY + SITE_API
    if seen != want:
        found.append(f"links {seen}, wanted {want}")
    boxes = nav.evaluate("n => [...n.querySelectorAll('a')].filter((a) => a.getClientRects().length && getComputedStyle(a).visibility !== 'hidden').map((a) => { const r = a.getBoundingClientRect(); return {x: r.x, width: r.width, height: r.height}; })")
    for (text, _, _, _), box in zip(rows, boxes):
        if box["height"] < b.TARGET_PX - 0.5 or box["width"] < b.TARGET_PX - 0.5 or box["x"] < -0.5 or box["x"] + box["width"] > size["width"] + 0.5:
            found.append(f"{text!r} box {box}")
    marked = len([1 for _, _, is_current, _ in rows if is_current])
    if marked != 1:
        found.append(f"{marked} links marked current")
    sideways = page.evaluate(NO_SIDEWAYS)
    if sideways > 0:
        found.append(f"{sideways} px of sideways scroll")
    if found:
        b.fail(f"DN1 the_site_navigation_fits_{size['width']}x{size['height']}_{state.replace(' ', '_')}: {found}")
    if not inline:
        page.locator("details.sitemenu summary").click()
        expect(nav).to_be_hidden()


def site_nav_keyboard(page):
    nav = page.get_by_role("navigation", name="Site menu", exact=True)
    summary = page.locator("details.sitemenu summary")
    summary.focus()
    page.keyboard.press("Enter")
    expect(nav).to_be_visible()
    page.keyboard.press("Tab")
    expect(nav.get_by_role("link").first).to_be_focused()
    page.keyboard.press("Escape")
    expect(nav).to_be_hidden()
    expect(summary).to_be_focused()


def site_features_reached(page):
    page.set_viewport_size(DESKTOP)
    reached = {h for _, h in SITE_PRIMARY + SITE_API}
    for href in sorted(reached):
        if href.startswith("https://"):
            continue
        answer = page.request.get(href.split("#")[0])
        if answer.status != 200:
            b.fail(f"DN3 every_navigation_link_opens: {href} answered {answer.status}")
    missing = [f"{what}: {path}" for what, paths in SITE_REACHED.items() for path in paths if path not in reached]
    if missing:
        b.fail(f"DN3 every_navigation_link_opens: features without a way to reach them: {missing}")
    app = page.request.get("/app.js").text()
    views = re.search(r"const VIEWS = \[([^\]]*)\]", app)
    found = set(re.findall(r'"([a-z]+)"', views.group(1))) if views else set()
    if found != SITE_VIEWS:
        b.fail(f"DN2 a_feature_without_a_way_to_reach_it_fails: app.js views are {sorted(found)}, the inventory lists {sorted(SITE_VIEWS)}; add the view to the inventory in specs/001zk-page-discover.md, to SITE_VIEWS and to the navigation")
    tags = {t["name"] for t in page.request.get("/openapi.json").json()["tags"]}
    if tags != SITE_TAGS:
        b.fail(f"DN2 a_feature_without_a_way_to_reach_it_fails: openapi.json tags are {sorted(tags)}, the inventory lists {sorted(SITE_TAGS)}; list the new group in specs/001zk-page-discover.md and SITE_TAGS")


SITE_PAGES = [("/docs/", "API and agents", False), ("/docs/quickstart/", "API and agents", False), ("/leaderboard/", "Leaderboard", True),
              ("/agents/", "Agent league", True), ("/challenge/", "Challenge", True),
              ("/terms/", "Help", True), ("/market/", "Market", True)]


def site_on_other_pages(run):
    ctx, page = run.context(viewport=DESKTOP)
    want = SITE_PRIMARY + SITE_API
    for path, current, inline in SITE_PAGES:
        for size in (NARROW, PHONE, DESKTOP):
            page.set_viewport_size(size)
            page.goto(path)
            use_inline = inline and size["width"] >= 1024
            if use_inline:
                nav = page.get_by_role("navigation", name="Site", exact=True)
            else:
                page.locator("details.sitemenu summary").click()
                nav = page.get_by_role("navigation", name="Site menu", exact=True)
            expect(nav.get_by_role("link", name="Challenge", exact=True)).to_be_visible()
            rows = header_links(page, nav)
            seen = [(text, href) for text, href, _, _ in rows]
            wanted = SITE_PRIMARY if use_inline else want
            wanted_marked = [current]
            marked = [text for text, _, is_current, _ in rows if is_current]
            sideways = page.evaluate(NO_SIDEWAYS)
            small = [text for text, _, _, height in rows if height < b.TARGET_PX - 0.5]
            if seen != wanted or marked != wanted_marked or sideways > 0 or small:
                b.fail(f"DN5 every_page_has_the_site_navigation: {path} at {size['width']} px: links {seen}, current {marked} (wanted {wanted_marked}), {sideways} px sideways, short targets {small}")
    run.close(ctx)
    b.passed("DN5 every_page_has_the_site_navigation: the API docs, the quickstart, the Leaderboard, the agent page, the Challenge, the terms and the Market page carry the same Site navigation at 320, 390 and 1280 px, with current links, 44 px targets and no sideways scroll")


HEADER_PAGES = [("/", "Trade", True), ("/docs/", "API and agents", False), ("/docs/quickstart/", "API and agents", False),
                ("/leaderboard/", "Leaderboard", True), ("/agents/", "Agent league", True), ("/challenge/", "Challenge", True), ("/terms/", "Help", True),
                ("/market/", "Market", True)]


HEADER_LINKS = """nav => [...nav.querySelectorAll("a")].filter((a) => a.getClientRects().length && getComputedStyle(a).visibility !== "hidden").map((a) => ({
    text: a.textContent.trim(), href: a.getAttribute("href").split("?v=")[0],
    current: a.getAttribute("aria-current") === "page", height: a.getBoundingClientRect().height}))"""


HEADER_BOXES = """inline => {
    const nav = document.querySelector(inline ? 'nav[aria-label="Site"]' : 'nav[aria-label="Site menu"]');
    const boxes = {};
    for (const a of nav.querySelectorAll("a")) {
      const box = a.getBoundingClientRect();
      boxes[a.getAttribute("href")] = [box.x, box.y, box.width, box.height];
    }
    for (const href of ["/agents/", "/challenge/"]) delete boxes[href];
    return boxes;
  }"""


def header_links(page, nav, settled=True):
    if settled:
        expect(nav.get_by_role("link", name="Challenge", exact=True)).to_be_visible()
    return [(row["text"], row["href"], row["current"], row["height"]) for row in nav.evaluate(HEADER_LINKS)]


def header_links_are_read_in_one_moment(run):
    for size in (PHONE, DESKTOP):
        ctx, page = run.context(viewport=size)
        held = []
        page.route("**/v1/markets", lambda route: held.append(route))
        page.route("**/v1/leaderboard?period=week*", lambda route: held.append(route))
        page.goto("/challenge/", wait_until="domcontentloaded")
        inline = size == DESKTOP
        if inline:
            nav = page.get_by_role("navigation", name="Site", exact=True)
        else:
            page.locator("details.sitemenu summary").click()
            nav = page.get_by_role("navigation", name="Site menu", exact=True)
        expect(nav).to_be_visible()
        early = header_links(page, nav, settled=False)
        names = [text for text, _, _, _ in early]
        if "Challenge" in names or "Agent league" in names or len(names) != (6 if inline else 6 + len(SITE_API)):
            b.fail(f"shared header: at {size['width']} px before the market answers the links are {names}")
        nav.get_by_role("link").first.focus()
        reached = []
        for _ in range(len(names) + 2):
            page.keyboard.press("Tab")
            reached.append(page.evaluate("() => document.activeElement.getAttribute('href')"))
        if "/agents/" in reached or "/challenge/" in reached:
            b.fail(f"shared header: at {size['width']} px Tab reached a hidden link: {reached}")
        before = page.evaluate(HEADER_BOXES, inline)
        for route in held:
            route.continue_()
        rows = header_links(page, nav)
        seen = [(text, href) for text, href, _, _ in rows]
        wanted = SITE_PRIMARY if inline else SITE_PRIMARY + SITE_API
        if seen != wanted:
            b.fail(f"shared header: at {size['width']} px after the market answers the links are {seen}, wanted {wanted}")
        after = page.evaluate(HEADER_BOXES, inline)
        moved = {href: (before[href], after[href]) for href in before if before[href] != after[href]}
        if moved:
            b.fail(f"shared header: at {size['width']} px links moved when the market answered: {moved}")
        run.close(ctx)
    b.passed("shared header: the links are read in one moment and nothing in the header moves when a late market answer shows Agent league and Challenge, at 390 and 1280 px")


def shared_header_matches(run):
    ctx, page = run.context(viewport=DESKTOP)
    problems = []
    for size in (NARROW, PHONE, DESKTOP):
        page.set_viewport_size(size)
        reference = None
        for path, current, inline in HEADER_PAGES:
            page.goto(path)
            header = page.locator("body > header")
            wordmark = header.get_by_role("img", name="FbatchEx", exact=True)
            pill = header.get_by_text("TEST MONEY", exact=True)
            expect(wordmark).to_be_visible()
            expect(pill).to_be_visible()
            boxes = [header.bounding_box()["height"], wordmark.bounding_box(), pill.bounding_box()]
            if reference is None:
                reference = boxes
            elif boxes != reference:
                problems.append(f"shared header: {path} at {size['width']} px has different header, wordmark or pill positions: {boxes} vs {reference}")
            use_inline = inline and size == DESKTOP
            if use_inline:
                nav = page.get_by_role("navigation", name="Site", exact=True)
            else:
                if path != "/terms/":
                    site_nav_keyboard(page)
                page.locator("details.sitemenu summary").click()
                nav = page.get_by_role("navigation", name="Site menu", exact=True)
            expect(nav).to_be_visible()
            rows = header_links(page, nav)
            seen = [(text, href) for text, href, _, _ in rows]
            wanted = SITE_PRIMARY if use_inline else SITE_PRIMARY + SITE_API
            wanted_marked = [current]
            marked = [text for text, _, is_current, _ in rows if is_current]
            sideways = page.evaluate(NO_SIDEWAYS)
            small = [text for text, _, _, height in rows if height < b.TARGET_PX - 0.5]
            if seen != wanted or marked != wanted_marked or sideways > 0 or small:
                problems.append(f"shared header: {path} at {size['width']} px: links {seen}, current {marked} (wanted {wanted_marked}), {sideways} px sideways, short targets {small}")
    run.close(ctx)
    if problems:
        b.fail("\n".join(problems))
    b.passed("shared header: all pages match the front page's wordmark, money pill and navigation at 320, 390 and 1280 px")


def market_page(run):
    ctx, page = run.context(viewport=DESKTOP)
    page.goto("/market/")
    heading = page.get_by_role("heading", name="BTC/USDT market", exact=True)
    expect(heading).to_be_visible()
    ticker = page.request.get("/v1/ticker")
    if ticker.status != 200:
        b.fail(f"DN6 Market ticker answered HTTP {ticker.status}")
    chart = page.get_by_role("region", name="Interactive price chart")
    depth = page.get_by_role("heading", name="Order book", exact=True)
    trades = page.get_by_role("heading", name="Recent trades", exact=True)
    expect(chart.locator("canvas").first).to_be_visible()
    expect(depth).to_be_visible()
    expect(trades).to_be_visible()
    if depth.bounding_box()["x"] <= chart.bounding_box()["x"] + chart.bounding_box()["width"]:
        b.fail("DN6 the Market chart and the order book are not in two desktop columns")
    for label in ("Last clearing price", "24 h change", "24 h high", "24 h low",
                  "24 h volume (BTC)", "24 h volume (USDT)", "24 h batches traded",
                  "Reference price", "Outside price", "Best bid", "Best offer", "Spread"):
        expect(page.get_by_text(label, exact=True)).to_be_visible()
    expect(page.get_by_text("As of the last batch", exact=False)).to_be_visible()
    expect(page.get_by_text("Next batch in", exact=True)).to_be_visible()
    expect(page.get_by_role("link", name="How batches work")).to_have_attribute("href", "/docs/#batches")
    expect(page.get_by_role("link", name="TradingView", exact=False)).to_be_visible()
    expect(page.locator("#mk-status")).to_contain_text("Updated")
    with page.expect_request(lambda r: "/v1/candles?interval=5m&" in r.url):
        page.get_by_role("button", name="5m", exact=True).press("Enter")
    for label in ("1m", "5m", "1h", "1d", "1D", "1W", "1M", "All"):
        expect(page.get_by_role("button", name=label, exact=True)).to_be_visible()
    page.get_by_role("button", name="1W", exact=True).click()
    expect(page.get_by_role("button", name="1W", exact=True)).to_have_attribute("aria-pressed", "true")
    page.get_by_text("Candle data", exact=True).click()
    expect(page.get_by_role("table", name="Candle data")).to_be_visible()
    run.close(ctx)
    b.passed("DN6 desktop Market shows a local canvas chart, interval and range controls, candle table, batch time and the ticker alongside depth and trades")

    for size in (NARROW, PHONE):
        ctx, page = run.context(viewport=size, is_mobile=True, has_touch=True)
        page.goto("/market/")
        chart = page.get_by_role("region", name="Interactive price chart")
        depth = page.get_by_role("tab", name="Depth", exact=True)
        trades = page.get_by_role("tab", name="Trades", exact=True)
        expect(chart.locator("canvas").first).to_be_visible()
        expect(depth).to_have_attribute("aria-selected", "true")
        if chart.bounding_box()["y"] >= depth.bounding_box()["y"]:
            b.fail(f"DN6 the Market chart does not precede the activity tabs at {size['width']} px")
        depth.focus()
        page.keyboard.press("ArrowRight")
        expect(trades).to_be_focused()
        expect(trades).to_have_attribute("aria-selected", "true")
        expect(page.get_by_role("table", name="Recent trades")).to_be_visible()
        expect(page.get_by_role("columnheader", name="Change")).to_be_visible()
        if page.evaluate(NO_SIDEWAYS) > 0:
            b.fail(f"DN6 Market scrolls sideways at {size['width']} px")
        depth.tap()
        expect(page.get_by_role("table", name="Bids")).to_be_visible()
        expect(page.get_by_role("table", name="Offers")).to_be_visible()
        if page.evaluate(NO_SIDEWAYS) > 0:
            b.fail(f"DN6 Market depth scrolls sideways at {size['width']} px")
        run.close(ctx)
    b.passed("DN6 phone Market shows the chart first and keyboard and touch switch between Depth and Trades without horizontal scroll at 320 and 390 px")


def build_log_in_footer(run):
    for size in (PHONE, DESKTOP):
        ctx, page = run.context(viewport=size)
        page.goto("/")
        expect(page.locator("#app h2").first).to_be_visible()
        link = page.locator("footer.site-links").get_by_role("link", name="Build log", exact=True)
        expect(link).to_be_visible()
        link.click()
        expect(page).to_have_url(re.compile(r"/log/(?:\?.*)?$"))
        b.heading(page, "Build log")
        run.close(ctx)
        b.passed(f"the front page footer opens the build log at {size['width']} px")


def public_pages(run):
    build_log_in_footer(run)
    site_on_other_pages(run)
    shared_header_matches(run)
    header_links_are_read_in_one_moment(run)
    market_page(run)


FAR_BOOK = {
    "as_of": "2026-12-30T00:00:00Z",
    "generation": "a" * 32,
    "watermark": {"seq": 1},
    "bids": [{"price": 4_799_900, "size": "10000"}, {"price": 4_799_800, "size": "5000"},
             {"price": 4_790_000, "size": "20000"}, {"price": 100, "size": "20000"}],
    "asks": [{"price": 4_800_100, "size": "10000"}, {"price": 4_800_200, "size": "5000"},
             {"price": 9_900_000, "size": "30000"}],
}


def axis_labels(page):
    chart = page.locator("#mk-chart")
    expect(chart).to_have_attribute("data-axis", re.compile(r"\d"))
    labels = json.loads(chart.get_attribute("data-axis"))
    width = float(chart.get_attribute("data-axis-width"))
    return labels, width


def market_axis_shows_full_prices(run):
    for size in (DESKTOP, PHONE):
        ctx, page = run.context(viewport=size)
        last = page.request.get("/v1/ticker").json()["last"]
        if not last:
            b.fail("DN9 the price axis check needs a clearing price on the ticker")
        price = last["price"] / 100
        page.goto("/market/")
        expect(page.locator("#mk-status")).to_contain_text("Updated")
        labels, width = axis_labels(page)
        values = [float(label.replace(",", "")) for label in labels]
        if not values or any(not price / 2 < v < price * 2 for v in values):
            b.fail(f"DN9 the_price_axis_shows_full_prices: at {size['width']} px the axis labels {labels} are not near the last price {price}")
        need = page.evaluate(
            "(labels) => { const c = document.createElement('canvas').getContext('2d');"
            " c.font = '12px sans-serif'; return Math.max(...labels.map((l) => c.measureText(l).width)); }", labels)
        if width < need:
            b.fail(f"DN9 the_price_axis_shows_full_prices: at {size['width']} px the axis is {width} px wide, its widest label needs {need:.0f} px")
        run.close(ctx)
    b.passed("DN9 the_price_axis_shows_full_prices: at 1280 and 390 px every price-axis label is within a factor of two of the ticker's last price and the axis is as wide as its widest label")


def market_depth_stays_near_the_middle(run):
    for size in (DESKTOP, PHONE):
        ctx, page = run.context(viewport=size)
        page.route("**/v1/book*", lambda route: route.fulfill(
            status=200, content_type="application/json", headers={"Cache-Control": "no-store"},
            body=json.dumps(FAR_BOOK)))
        page.goto("/market/")
        expect(page.locator("#mk-status")).to_contain_text("Updated")
        if size["width"] < 1024:
            page.get_by_role("tab", name="Depth", exact=True).click()
        band = page.locator("#mk-depth-band")
        expect(band).to_contain_text("2.0000 BTC bid outside the band")
        expect(band).to_contain_text("3.0000 BTC offer outside the band")
        expect(page.locator("#mk-bids tbody tr")).to_have_count(3)
        expect(page.locator("#mk-asks tbody tr")).to_have_count(2)
        expect(page.locator("#mk-bids td").filter(has_text=re.compile(r"^1\.00$"))).to_have_count(0)
        expect(page.locator("#mk-bids tbody tr").first).to_contain_text("47999.00")
        low = float(page.locator("#mk-depth-chart").get_attribute("data-low"))
        high = float(page.locator("#mk-depth-chart").get_attribute("data-high"))
        if low < 45_000 or high > 51_000:
            b.fail(f"DN10 the_depth_chart_stays_within_the_band: at {size['width']} px it spans {low} to {high}")
        toggle = page.get_by_role("button", name="Show all depth", exact=True)
        expect(toggle).to_have_attribute("aria-pressed", "false")
        toggle.click()
        expect(toggle).to_have_attribute("aria-pressed", "true")
        expect(page.locator("#mk-bids tbody tr")).to_have_count(4)
        expect(page.locator("#mk-bids td").filter(has_text=re.compile(r"^1\.00$"))).to_have_count(1)
        expect(page.locator("#mk-depth-chart")).to_have_attribute("data-low", "1")
        expect(band).to_contain_text("Showing all depth")
        if page.evaluate(NO_SIDEWAYS) > 0:
            b.fail(f"DN10 Market depth scrolls sideways at {size['width']} px")
        run.close(ctx)
    b.passed("DN10 the_depth_chart_and_ladder_stay_within_five_percent_of_the_middle: with a 2 BTC bid at 1.00 USDT in the book, 1280 and 390 px show only in-band levels and name the BTC outside the band, and Show all depth brings the far levels back")


def whats_new(run):
    news = run.context(viewport=PHONE)
    ctx, page = news
    text = page.request.get("/whatsnew.js").text()
    first = json.loads(re.search(r"window\.fbxNews\s*=\s*(\[.*\])", text, re.S).group(1))[0]["text"]
    page.goto("/")
    line = page.locator("#whatsnew")
    expect(line).to_contain_text(first)
    box = line.bounding_box()
    if box["y"] + box["height"] > PHONE["height"]:
        b.fail(f"DN7 whats_new_shows_on_the_first_screen: the line ends at y {box['y'] + box['height']:.0f}, below the {PHONE['height']} px screen")
    index = page.request.get("/api-index.json")
    if index.status != 200 or "json" not in index.headers.get("content-type", ""):
        b.fail(f"DN8 the_api_index_is_served: /api-index.json answered {index.status} {index.headers.get('content-type')}")
    run.close(ctx)
    b.passed("DN7 whats_new_shows_on_the_first_screen: the first line of whatsnew.js shows under the top bar on a 390x844 phone, inside the first screen")
    b.passed("DN8 the_api_index_is_served: /api-index.json answers 200 as JSON")


def site_navigation(run, page):
    build_log_in_footer(run)
    ctx, out = run.context(viewport=DESKTOP)
    out.goto("/")
    expect(out.locator("#app h2").first).to_be_visible()
    for size in (NARROW, PHONE, TABLET, DESKTOP):
        site_nav_at(out, size, "signed out")
    run.close(ctx)
    b.passed("DN1 the_site_navigation_is_on_the_signed_out_page: Trade, Leaderboard, Challenge, Market, History, API and agents and Help show at 320, 390, 820 and 1280 wide, inline at 1280 and in the Menu panel below 1024, each target at least 44 px, one marked current, no sideways scroll")
    b.show(page, "Trade")
    expect(page.locator("#whatsnew")).to_be_hidden()
    for size in (NARROW, PHONE, TABLET, DESKTOP):
        site_nav_at(page, size, "signed in")
    b.show(page, "History")
    page.set_viewport_size(PHONE)
    page.locator("details.sitemenu summary").click()
    expect(page.get_by_role("navigation", name="Site menu", exact=True).get_by_role("link", name="History", exact=True)).to_have_attribute("aria-current", "page")
    page.locator("details.sitemenu summary").click()
    b.show(page, "Trade")
    b.passed("DN1 the_site_navigation_is_on_the_signed_in_page: the same links sit in the Menu panel at 320, 390, 820 and 1280 wide, the History view marks History current, and the trade view keeps its own view bar")
    site_nav_keyboard(page)
    b.passed("DN4 the_menu_works_by_keyboard: Enter on Menu opens it, Tab reaches the first link, Escape closes it and puts focus back on Menu")
    site_on_other_pages(run)
    shared_header_matches(run)
    market_page(run)
    market_axis_shows_full_prices(run)
    market_depth_stays_near_the_middle(run)
    whats_new(run)
    site_features_reached(page)
    b.passed("DN2 a_feature_without_a_way_to_reach_it_fails: every view in app.js, every openapi.json group and every page in the inventory is reached from the navigation, and each navigation link answers 200")
    page.set_viewport_size(DESKTOP)


def checks(run):
    front_door(run)
    ctx, page = run.context(viewport=DESKTOP)
    email, password, *_ = signed_out_routes(run, page)
    sign_in_limits(run, email, password)
    new_user_on_a_phone(page)
    expect(page.get_by_label("USDT available")).to_have_text("10000.000000")
    faucet_refusals(page)
    waiting_said(page)
    opened = b.session(page)["opened"]
    views_one_step(page)
    phone_bar(page)
    site_navigation(run, page)
    buy_in_three(run, page)
    one_screen(page)
    outside_price(page)
    operator_note(page)
    outside_ages_and_goes_stale(run, page)
    pending_across_views(run, page, opened)
    cancel_all_asks(run, page)
    quick_sizes(page)
    ticket_words(page)
    reference_and_states(page)
    fits_while_unavailable(page)
    message_cleared(page)
    wordmark_clear(page)
    labels_clear(page)
    focus_clear(page)
    focus_kept(page)
    reflow(page)
    run.close(ctx)
