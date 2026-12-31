import json
import os
import re
import secrets
import sys
import time
import types
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b
import clients

API = re.compile(r"^http://127\.0\.0\.1:8080/(?:v1|auth)(?:[/?]|$)")
STATUS = "/v1/status"
STATUS_POLL_S = 2.0
RETRY_FIRST_S = 1.0
DISPATCH_S = 0.5
ORDER_RETRY_AFTER_S = 32
RATE_RETRY_AFTER_S = 10
RESEND_RETRY_AFTER_S = 2
OUTAGE_RETRY_AFTER_S = 3
WATCH_SIGN_IN = """
(() => {
  const look = () => {
    for (const h of document.querySelectorAll("h2")) {
      if (h.textContent === "Sign in" && !sessionStorage.getItem("__signInShown")) sessionStorage.setItem("__signInShown", String(Date.now()));
    }
  };
  window.__watchSignIn = () => {
    sessionStorage.setItem("__watchSignIn", "1");
    sessionStorage.removeItem("__signInShown");
    look();
    new MutationObserver(look).observe(document, { subtree: true, childList: true, characterData: true });
  };
  if (sessionStorage.getItem("__watchSignIn")) {
    new MutationObserver(look).observe(document, { subtree: true, childList: true, characterData: true });
  }
})();
"""


def caddy_lost():
    raw = os.environ.get("FBX_CADDY_LOST")
    if not raw:
        b.fail("FBX_CADDY_LOST names no Caddy upstream_lost answer")
    lost = json.loads(raw)
    if set(lost) != {"body", "retry_after"} or json.loads(lost["body"]).get("outcome") != "unknown":
        b.fail(f"FBX_CADDY_LOST is not Caddy's typed 502: {raw}")
    return lost


class Stand:
    def __init__(self, page):
        self.page = page
        self.rules = []
        self.log = []
        self.answered = []
        self.requests = {}
        self.lost = caddy_lost()
        page.route(API, self.handle)
        page.on("response", self.response)
        page.on("requestfailed", self.failed)

    def path(self, url):
        return url.removeprefix(b.BASE)

    def response(self, r):
        if API.match(r.url):
            self.answered.append((time.monotonic(), r.request.method, self.path(r.url), r.status))
            if r.request in self.requests:
                self.requests[r.request]["outcome"] = r.status

    def failed(self, request):
        if request in self.requests:
            self.requests[request]["outcome"] = "failed"

    def handle(self, route):
        r = route.request
        path = self.path(r.url)
        at = time.monotonic()
        for match, act in self.rules:
            if match(r.method, path):
                self.log.append((at, r.method, path, act.__name__))
                self.requests[r] = {"sent": at, "method": r.method, "path": path, "act": act.__name__, "outcome": None}
                act(route)
                return
        self.log.append((at, r.method, path, "passed"))
        self.requests[r] = {"sent": at, "method": r.method, "path": path, "act": "passed", "outcome": None}
        route.continue_()

    def clear(self):
        self.rules = []

    def since(self, at):
        return [e for e in self.log if e[0] >= at]

    def answer_lost(self, route):
        route.fulfill(status=502, headers={"Content-Type": "application/json", "Retry-After": self.lost["retry_after"],
                                           "Cache-Control": "no-store"}, body=self.lost["body"])


def lost(stand):
    def caddy_502(route):
        stand.answer_lost(route)
    return caddy_502


def typed(code, outcome, retry_after, state=None):
    def exchange_503(route):
        body = {"code": code, "message": f"stand-in {code}", "outcome": outcome}
        if state is not None:
            body["state"] = state
        headers = {"Cache-Control": "no-store"}
        if retry_after is not None:
            headers["Retry-After"] = str(retry_after)
        route.fulfill(status=503, headers=headers, json=body)
    return exchange_503


def committed_then_lost(stand, seen):
    def commit_then_502(route):
        answer = route.fetch()
        seen.append(answer.json())
        stand.answer_lost(route)
    return commit_then_502


def held(routes):
    def never_answered(route):
        routes.append(route)
    return never_answered


def status_path(method, path):
    return method == "GET" and path == STATUS


def reads(method, path):
    return method == "GET" and path != STATUS


def trading_read(method, path):
    return method == "GET" and (path in ("/v1/balance", "/v1/orders/open") or path.startswith("/v1/history?"))


def rate(retry_after):
    def exchange_429(route):
        route.fulfill(status=429, headers={"Retry-After": str(retry_after), "Cache-Control": "no-store"},
                      json={"code": "rate", "message": "too many requests"})
    return exchange_429


def aal(route):
    route.fulfill(status=403, headers={"Cache-Control": "no-store"},
                  json={"code": "aal", "message": "a second factor is required"})


def anything(method, path):
    return True


def order_posts(method, path):
    return method == "POST" and path == "/v1/orders"


CONTRAST = b.Contrast()


def shade(page, state, required):
    for scheme in ("light", "dark"):
        page.emulate_media(color_scheme=scheme)
        CONTRAST.measure(page, scheme, state, required)
    page.emulate_media(color_scheme="no-override")


def connection(page):
    return page.locator("#connection")


def pending_line(page):
    return page.locator("#pending-order")


def wait_for(page, what, condition):
    deadline = time.monotonic() + b.WAIT_MS / 1000
    while not condition():
        if time.monotonic() > deadline:
            b.explain(page)
            b.fail(f"{what} did not happen within {b.WAIT_MS / 1000:.0f} s")
        page.wait_for_timeout(50)


def entries(stand, method, path, start=0.0):
    return [e for e in stand.log if e[1] == method and e[2] == path and e[0] >= start]


def order_bodies(t, start):
    return [json.loads(r.post_data) for r in t.run.requests[start:] if r.method == "POST" and r.url == b.BASE + "/v1/orders" and r.post_data]


def never_signed_in(page):
    if page.evaluate("sessionStorage.getItem('__signInShown')"):
        b.fail("the page showed the Sign in screen during the outage")


def keeps_session(t):
    page, stand = t.page, t.stand
    b.settled(page)
    page.evaluate("window.__watchSignIn()")
    start = len(t.run.requests)
    stand.rules = [(anything, lost(stand))]
    expect(connection(page)).to_contain_text("temporarily unavailable")
    expect(connection(page)).to_contain_text("you stay signed in")
    expect(page.get_by_label("Connection", exact=True)).to_have_text("Unavailable")
    shade(page, "outage band and connection state", ("#connection", "#live span"))
    armed = time.monotonic()
    wait_for(page, "two /v1/status polls during the outage", lambda: len(entries(stand, "GET", STATUS, armed)) >= 2)
    b.heading(page, "Trading")
    stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (anything, typed("stopped", "unknown", 2))]
    armed = time.monotonic()
    wait_for(page, "a /v1/status poll answered 503 stopped", lambda: len(entries(stand, "GET", STATUS, armed)) >= 1)
    b.heading(page, "Trading")
    page.reload()
    b.heading(page, "Temporarily unavailable")
    expect(page.get_by_text("the exchange is restarting", exact=True)).to_be_visible()
    expect(connection(page)).not_to_contain_text("you stay signed in")
    reloaded = time.monotonic()
    whoami = [e for e in stand.since(reloaded - 1) if e[2] == "/auth/sessions/whoami"]
    armed = time.monotonic()
    wait_for(page, "two /v1/status polls after a reload during the outage", lambda: len(entries(stand, "GET", STATUS, armed)) >= 2)
    b.heading(page, "Temporarily unavailable")
    never_signed_in(page)
    if not any(e[3] == "exchange_503" for e in stand.log if e[2] == "/auth/sessions/whoami"):
        b.fail(f"the reload's session read was not answered 503 stopped: {whoami}")
    stand.clear()
    b.heading(page, "Trading")
    expect(page.get_by_label("USDT available")).not_to_have_text("…")
    expect(connection(page)).to_have_text("")
    never_signed_in(page)
    logins = [r.url for r in t.run.requests[start:] if "/self-service/login" in r.url]
    if logins:
        b.fail(f"the page started a sign-in during the outage: {logins}")
    page.evaluate("sessionStorage.removeItem('__watchSignIn')")


def restart_words(t):
    page, stand = t.page, t.stand
    b.settled(page)
    stand.rules = [(status_path, typed("standby", "not_applied", 2, "standby")), (anything, typed("standby", "not_applied", 2))]
    armed = time.monotonic()
    wait_for(page, "two /v1/status polls answered 503 standby", lambda: len(entries(stand, "GET", STATUS, armed)) >= 2)
    expect(connection(page)).to_have_text("temporarily unavailable: the exchange is restarting; you stay signed in; retrying by itself")
    expect(page.locator("body")).not_to_contain_text("standby")
    stand.clear()
    expect(connection(page)).to_have_text("")


def lost_order(t):
    page, stand = t.page, t.stand
    b.settled(page)
    start = len(t.run.requests)
    seen = []
    commit = committed_then_lost(stand, seen)

    def first_then_down(route):
        stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (anything, lost(stand))]
        commit(route)

    first_then_down.__name__ = "commit_then_502"
    stand.rules = [(order_posts, first_then_down)]
    b.place(page, "buy", "90000.00", "0.0001")
    expect(pending_line(page)).to_contain_text("not confirmed yet")
    expect(pending_line(page)).to_contain_text("outcome unknown")
    expect(b.status_line(page)).to_contain_text("not confirmed yet")
    shade(page, "pending order line", ("#pending-order", "#status"))
    if not seen or seen[0].get("reply") != "accepted":
        b.fail(f"the order did not reach the exchange before its answer was lost: {seen}")
    order = seen[0]["order"]
    wait_for(page, "a resend of the pending order during the outage", lambda: len(order_bodies(t, start)) >= 2)
    for text in ("refused", "rejected"):
        if text in b.status_line(page).inner_text():
            b.fail(f"an order whose answer was lost is shown as {text}: {b.status_line(page).inner_text()!r}")
    b.heading(page, "Trading")
    stand.clear()
    expect(b.status_line(page)).to_contain_text(f"accepted as order {order}")
    expect(pending_line(page)).to_have_text("")
    sent = order_bodies(t, start)
    if any(body != sent[0] for body in sent):
        b.fail(f"the pending order was resent with other terms or another client_id: {sent}")
    client_id = sent[0]["client_id"]
    accepted = [e for e in b.history(page, t.opened) if e["kind"] == "order_accepted" and e["body"].get("client_id") == client_id]
    if len(accepted) != 1:
        b.fail(f"client_id {client_id} is in the history {len(accepted)} times as order_accepted, not once")
    expect(b.open_rows(page, "90000.00")).to_have_count(1)
    t.lost_order = order
    t.lost_client_id = client_id
    t.lost_sends = len(sent)


def lost_cancel(t):
    page, stand = t.page, t.stand
    b.settled(page)
    row = b.open_rows(page, "90000.00")
    expect(row).to_have_count(1)
    target = f"/v1/orders/{t.lost_order}"
    expect(row).to_contain_text(f"order {t.lost_order}")
    seen = []
    commit = committed_then_lost(stand, seen)

    def first_then_down(route):
        stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (anything, lost(stand))]
        commit(route)

    first_then_down.__name__ = "commit_then_502"
    stand.rules = [(lambda m, p: m == "DELETE" and p == target, first_then_down)]
    b.write(page, row.get_by_role("button", name="Cancel"))
    expect(b.status_line(page)).to_contain_text("outcome unknown")
    expect(b.status_line(page)).to_contain_text("the cancel is not sent again")
    armed = time.monotonic()
    wait_for(page, "two /v1/status polls after a lost cancel", lambda: len(entries(stand, "GET", STATUS, armed)) >= 2)
    stand.clear()
    expect(b.open_rows(page, "90000.00")).to_have_count(0)
    deletes = [r for r in t.run.requests if r.method == "DELETE" and r.url == b.BASE + target]
    if len(deletes) != 1:
        b.fail(f"a cancel whose answer was lost in an outage was sent {len(deletes)} times, not once")
    if not seen or seen[0].get("reply") not in ("cancelled", "queued"):
        b.fail(f"the cancel did not reach the exchange before its answer was lost: {seen}")


STATUS_TEXTS = """
(() => {
  window.__statusTexts = [];
  const line = document.getElementById("status");
  new MutationObserver(() => window.__statusTexts.push(line.textContent)).observe(line, { subtree: true, childList: true, characterData: true });
})()
"""


def lost_order_rate_limited(t):
    page, stand = t.page, t.stand
    b.settled(page)
    page.evaluate(STATUS_TEXTS)
    start = len(t.run.requests)
    stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (anything, lost(stand))]
    b.place(page, "buy", "91000.00", "0.0001")
    expect(pending_line(page)).to_contain_text("outcome unknown")
    armed = time.monotonic()
    stand.rules = [(order_posts, rate(RESEND_RETRY_AFTER_S))]
    refused = lambda: [e for e in stand.since(armed) if e[3] == "exchange_429"]
    wait_for(page, "four resends after serving answered 429", lambda: len(refused()) >= 4)
    sends = [e[0] for e in refused()]
    arrived = sorted(a[0] for a in stand.answered if a[1] == "POST" and a[2] == "/v1/orders" and a[3] == 429 and a[0] >= armed)
    early = []
    for i in range(1, len(sends)):
        if sends[i] - sends[i - 1] >= RESEND_RETRY_AFTER_S:
            continue
        if i - 1 < len(arrived) and sends[i] < arrived[i - 1]:
            early.append(i)
            continue
        b.fail(f"an order answered 429 with Retry-After: {RESEND_RETRY_AFTER_S} was resent {sends[i] - sends[i - 1]:.2f} s after the resend before it, sent after that 429 arrived")
    if len(early) > 1:
        b.fail(f"more than one resend was already in flight when a 429 arrived: resends {early}")
    expect(pending_line(page)).to_contain_text("not confirmed yet")
    stand.clear()
    expect(b.status_line(page)).to_contain_text("accepted as order")
    expect(pending_line(page)).to_have_text("")
    sent = order_bodies(t, start)
    if len(sent) < 5 or any(body != sent[0] for body in sent):
        b.fail(f"an unknown order answered 429 on its resend was not resent on its client_id with the same terms: {sent}")
    texts = page.evaluate("window.__statusTexts")
    shown = [x for x in texts if "refused" in x or "rejected" in x]
    if shown:
        b.fail(f"an order whose outcome was unknown was shown as refused or rejected: {shown}")
    expect(b.open_rows(page, "91000.00")).to_have_count(1)


def pending_in_outage(t, price):
    page, stand = t.page, t.stand
    b.settled(page)
    page.evaluate("window.__watchSignIn()")
    start = len(t.run.requests)
    stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (anything, lost(stand))]
    b.place(page, "buy", price, "0.0001")
    expect(pending_line(page)).to_contain_text("outcome unknown")
    return start


def accepted_once(t, start, price, what):
    page = t.page
    expect(b.status_line(page)).to_contain_text("accepted as order")
    expect(pending_line(page)).to_have_text("")
    sent = order_bodies(t, start)
    if len(sent) < 2 or any(body != sent[0] for body in sent):
        b.fail(f"{what}: the pending order was not resent on its client_id with the same terms: {sent}")
    client_id = sent[0]["client_id"]
    accepted = [e for e in b.history(page, t.opened) if e["kind"] == "order_accepted" and e["body"].get("client_id") == client_id]
    if len(accepted) != 1:
        b.fail(f"{what}: client_id {client_id} is in the history {len(accepted)} times as order_accepted, not once")
    expect(b.open_rows(page, price)).to_have_count(1)
    never_signed_in(page)
    page.evaluate("sessionStorage.removeItem('__watchSignIn')")


def rate_kept_on_wake(t):
    page, stand = t.page, t.stand
    start = pending_in_outage(t, "86000.00")
    armed = time.monotonic()
    stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (order_posts, rate(RATE_RETRY_AFTER_S)),
                   (anything, lost(stand))]
    wait_for(page, "a resend in the outage answered 429", lambda: any(e[3] == "exchange_429" for e in stand.since(armed)))
    limited = [e[0] for e in stand.since(armed) if e[3] == "exchange_429"][0]
    flip = time.monotonic()
    if flip > limited + RATE_RETRY_AFTER_S - STATUS_POLL_S - DISPATCH_S:
        b.fail(f"the set-up took {flip - limited:.2f} s after the 429, too long to test that its {RATE_RETRY_AFTER_S} s Retry-After is kept")
    stand.clear()
    wait_for(page, "the order resent after serving", lambda: len(entries(stand, "POST", "/v1/orders", flip)) >= 1)
    again = entries(stand, "POST", "/v1/orders", flip)[0][0]
    if again - limited < RATE_RETRY_AFTER_S:
        b.fail(f"an order answered 429 with Retry-After: {RATE_RETRY_AFTER_S} was resent {again - limited:.2f} s later, when /v1/status turned serving")
    accepted_once(t, start, "86000.00", "a 429 kept across a serving transition")


def step_up_restart(t):
    page, stand = t.page, t.stand
    start = pending_in_outage(t, "85000.00")
    stepped = {"left": 1}

    def aal_once(route):
        if stepped["left"]:
            stepped["left"] -= 1
            aal(route)
            return
        stand.answer_lost(route)

    aal_once.__name__ = "exchange_403"
    armed = time.monotonic()
    stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (order_posts, aal_once),
                   (lambda m, p: m == "GET" and p == "/v1/session", typed("stopped", "unknown", 2)),
                   (lambda m, p: p == "/auth/sessions/whoami", lambda route: route.continue_()),
                   (anything, lost(stand))]
    wait_for(page, "a step-up's session read answered 503", lambda: any(e[2] == "/v1/session" and e[3] == "exchange_503" for e in stand.since(armed)))
    b.heading(page, "Temporarily unavailable")
    expect(page.get_by_text("the exchange is restarting; you stay signed in", exact=True)).to_be_visible()
    stand.clear()
    b.heading(page, "Trading")
    accepted_once(t, start, "85000.00", "a step-up whose session read failed")


def off_chain_keeps(t):
    page, stand = t.page, t.stand
    start = pending_in_outage(t, "84000.00")
    opened = t.opened
    recovered = {"left": 1}

    def off_chain_once(route):
        if recovered["left"]:
            recovered["left"] -= 1
            route.fulfill(status=409, headers={"Cache-Control": "no-store"},
                          json={"code": "off_chain", "message": "that position is not on the active chain",
                                "recovery": opened, "watermark": opened, "generation": opened["gen"]})
            return
        route.continue_()

    off_chain_once.__name__ = "exchange_409"
    stand.rules = [(order_posts, rate(RATE_RETRY_AFTER_S)),
                   (lambda m, p: m == "GET" and p.startswith("/v1/history?"), off_chain_once)]
    wait_for(page, "a history read answered off_chain", lambda: recovered["left"] == 0)
    expect(pending_line(page)).to_contain_text("not confirmed yet")
    stand.clear()
    accepted_once(t, start, "84000.00", "an off_chain answer")


def retry_waits(t):
    page, stand = t.page, t.stand
    start = pending_in_outage(t, "82000.00")
    armed = time.monotonic()
    stand.rules = [(order_posts, rate(RATE_RETRY_AFTER_S))]
    wait_for(page, "a resend after serving answered 429",
             lambda: any(a[1] == "POST" and a[2] == "/v1/orders" and a[3] == 429 and a[0] >= armed for a in stand.answered))
    limited = [e[0] for e in stand.since(armed) if e[3] == "exchange_429"][0]
    b.place(page, "buy", "82000.00", "0.0001", settle=False)
    retry = page.get_by_role("button", name="Retry")
    expect(retry).to_be_visible()
    clicked = time.monotonic()
    if clicked > limited + RATE_RETRY_AFTER_S - DISPATCH_S:
        b.fail(f"the set-up took {clicked - limited:.2f} s after the 429, too long to test that Retry keeps its {RATE_RETRY_AFTER_S} s Retry-After")
    retry.click()
    expect(b.status_line(page)).to_contain_text("sent again on the same order number by itself in")
    shade(page, "Retry inside a 429 wait", ("#status",))
    stand.clear()
    wait_for(page, "the order resent after Retry", lambda: len(entries(stand, "POST", "/v1/orders", clicked)) >= 1)
    again = entries(stand, "POST", "/v1/orders", clicked)[0][0]
    if again - limited < RATE_RETRY_AFTER_S:
        b.fail(f"Retry sent an order answered 429 with Retry-After: {RATE_RETRY_AFTER_S} again {again - limited:.2f} s later")
    accepted_once(t, start, "82000.00", "Retry inside a 429's wait")


def account_switch(t):
    ctx, page = t.run.context()
    ctx.add_init_script(WATCH_SIGN_IN)
    page.goto("/")
    b.heading(page, "Sign in")
    b.next_account(page)
    b.write(page, page.get_by_role("button", name="Claim faucet"))
    expect(page.get_by_label("USDT available")).to_have_text("10000.000000")
    u = types.SimpleNamespace(run=t.run, ctx=ctx, page=page, stand=Stand(page), opened=b.session(page)["opened"])
    stand = u.stand
    start = pending_in_outage(u, "83000.00")
    page.evaluate("sessionStorage.removeItem('__watchSignIn')")
    client_id = order_bodies(u, start)[0]["client_id"]
    other = ctx.new_page()
    other.goto("/")
    b.heading(other, "Trading")
    other.get_by_role("button", name="Sign out").click()
    b.heading(other, "Sign in")
    b.next_account(other)
    opened = b.session(other)["opened"]
    other.close()
    stepped = {"left": 1}

    def aal_once(route):
        if stepped["left"]:
            stepped["left"] -= 1
            aal(route)
            return
        stand.answer_lost(route)

    aal_once.__name__ = "exchange_403"
    armed = time.monotonic()
    stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (order_posts, aal_once),
                   (lambda m, p: m == "GET" and p == "/v1/session", typed("stopped", "unknown", 2)),
                   (lambda m, p: p == "/auth/sessions/whoami", lambda route: route.continue_()),
                   (anything, lost(stand))]
    wait_for(page, "a step-up's session read answered 503", lambda: any(e[2] == "/v1/session" and e[3] == "exchange_503" for e in stand.since(armed)))
    b.heading(page, "Temporarily unavailable")
    shade(page, "restarting screen", ("h2", "#app p"))
    resumed = time.monotonic()
    stand.clear()
    b.heading(page, "Trading")
    expect(b.status_line(page)).to_contain_text("order not sent: you are now signed in as a different account")
    shade(page, "account changed", ("#status",))
    expect(pending_line(page)).to_have_text("")
    sent = [e for e in stand.since(resumed) if e[1] == "POST" and e[2] == "/v1/orders"]
    if sent:
        b.fail(f"after another tab signed in as a second account, the first account's pending order was sent: {sent}")
    placed = [e for e in b.history(page, opened) if e["kind"] in ("order_accepted", "order_rejected") and e["body"].get("client_id") == client_id]
    if placed:
        b.fail(f"the second account's history holds the first account's pending order {client_id}: {placed}")
    ctx.close()


def passed_through(route):
    route.continue_()


def csrf_refused(route):
    route.fulfill(status=403, headers={"Cache-Control": "no-store"}, json={"code": "csrf", "message": "stand-in csrf"})


def password_change_elsewhere(t, csrf):
    ctx, page = t.run.context()
    ctx.add_init_script(WATCH_SIGN_IN)
    page.goto("/")
    b.heading(page, "Sign in")
    email, password, secret, step = b.next_account(page)
    b.write(page, page.get_by_role("button", name="Claim faucet"))
    expect(page.get_by_label("USDT available")).to_have_text("10000.000000")
    u = types.SimpleNamespace(run=t.run, ctx=ctx, page=page, stand=Stand(page), opened=b.session(page)["opened"])
    stand = u.stand
    start = pending_in_outage(u, "84000.00" if csrf else "84500.00")
    client_id = order_bodies(u, start)[0]["client_id"]
    other_ctx, other = t.run.context()
    other.goto("/")
    b.sign_in(other, email, password)
    step = b.second_factor(other, secret, step)
    b.open_password_change(other)
    new = secrets.token_urlsafe(18)
    b.password_form(other, new, new)
    b.heading(other, "Trading")
    expect(b.status_line(other)).to_have_text(b.PASSWORD_DONE)
    other_ctx.close()
    cleared = time.monotonic()
    if csrf:
        stand.rules = [(status_path, passed_through), (order_posts, csrf_refused),
                       (lambda m, p: m == "GET" and p == "/v1/session", passed_through), (anything, lost(stand))]
    else:
        stand.clear()
    b.heading(page, "Sign in")
    expect(b.status_line(page)).to_have_text("your session ended; sign in again")
    shown = page.evaluate("sessionStorage.getItem('__signInShown')")
    if not shown:
        b.fail("the Sign in screen showed without the page's own stamp")
    signed_out = time.monotonic() - (time.time() - int(shown) / 1000)
    page.evaluate("sessionStorage.removeItem('__watchSignIn')")
    stand.clear()
    again = time.monotonic()
    b.sign_in(page, email, new)
    b.second_factor(page, secret, step)
    back = time.monotonic()
    wait_for(page, "two balance reads after signing in again", lambda: len(entries(stand, "GET", "/v1/balance", back)) >= 2)
    expect(pending_line(page)).to_have_text("")
    posts = [e for e in stand.since(cleared) if e[1] == "POST" and e[2] == "/v1/orders" and e[0] < signed_out]
    after = [e for e in stand.since(signed_out) if e[1] == "POST" and e[2] == "/v1/orders"]
    if after:
        b.fail(f"after the page showed Sign in, the ended session's pending order was sent: {after}")
    if csrf:
        asked = [e for e in stand.since(cleared) if e[1] == "GET" and e[2] == "/v1/session" and e[0] < signed_out]
        refreshes = [e[3] for e in stand.answered if e[1] == "GET" and e[2] == "/v1/session" and cleared <= e[0] < again]
        if not posts or any(e[3] != "csrf_refused" for e in posts) or not asked or 401 not in refreshes:
            b.fail(f"the order posts answered 403 csrf were not followed by a session read answered 401 and Sign in: posts {posts}, session reads sent {asked}, answered {refreshes}")
        case = f"{len(posts)} order post(s) answered 403 csrf, a session read answered 401, then Sign in and nothing more"
    elif posts:
        orders = [r for r in stand.requests.values() if r["method"] == "POST" and r["path"] == "/v1/orders" and r["sent"] < signed_out]
        problems = clients.old_session_order_problems(orders, cleared)
        if problems:
            b.fail(f"after the password change was acknowledged an order post of the old session was not answered 401 or left uncompleted: {problems}; {orders}")
        mine = [r for r in orders if r["sent"] >= cleared and r["act"] == "passed"]
        case = f"{len(mine)} order post(s) after the change: {sum(r['outcome'] == 401 for r in mine)} answered 401, {sum(r['outcome'] != 401 for r in mine)} never completed"
    else:
        case = "no order post after the change; a read's 401 ended the session first"
    placed = [e for e in b.history(page, u.opened) if e["kind"] in ("order_accepted", "order_rejected") and e["body"].get("client_id") == client_id]
    if placed:
        b.fail(f"the pending order {client_id} of the session the password change ended is in the history: {placed}")
    ctx.close()
    return case


def second_factor_restart(t):
    ctx, page = t.run.context()
    ctx.add_init_script(WATCH_SIGN_IN)
    page.goto("/")
    b.heading(page, "Sign in")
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
    page.evaluate("window.__watchSignIn()")
    stand = Stand(page)
    stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")),
                   (lambda m, p: m == "GET" and p == "/auth/self-service/settings/browser", typed("stopped", "unknown", 2))]
    armed = time.monotonic()
    page.reload()
    wait_for(page, "the settings flow answered 503", lambda: any(e[3] == "exchange_503" and e[2].startswith("/auth/self-service/settings") for e in stand.since(armed)))
    b.heading(page, "Temporarily unavailable")
    expect(page.get_by_text("the exchange is restarting; you stay signed in", exact=True)).to_be_visible()
    never_signed_in(page)
    stand.clear()
    b.heading(page, "Second factor")
    never_signed_in(page)
    ctx.close()


def expired_code_step(t):
    ctx, page = t.run.context()
    email, password, secret, step = b.enrolled_account(page)
    page.get_by_role("button", name="Sign out").click()
    b.sign_in(page, email, password)
    b.heading(page, "Authenticator code")
    stand = Stand(page)

    def expired(method, path):
        return method == "POST" and path.startswith("/auth/self-service/login?flow=")

    def session_401(route):
        route.fulfill(status=401, headers={"Cache-Control": "no-store"},
                      json={"code": "session", "message": "sign in again"})

    stand.rules = [(expired, session_401)]
    page.get_by_label("Code").fill("000000")
    page.get_by_role("button", name="Continue").click()
    b.heading(page, "Sign in")
    expect(page.get_by_text("your sign-in expired; sign in again", exact=True)).to_be_visible()
    expect(page.locator("body")).not_to_contain_text("the exchange is not answering")
    stand.clear()
    b.sign_in(page, email, password)
    b.second_factor(page, secret, step)
    ctx.close()


def start_again_button(t):
    ctx, page = t.run.context()
    email, password, secret, step = b.enrolled_account(page)
    page.get_by_role("button", name="Sign out").click()
    b.sign_in(page, email, password)
    b.heading(page, "Authenticator code")
    page.get_by_role("button", name="Sign out and start again").click()
    b.heading(page, "Sign in")
    expect(page.get_by_text("signed out; sign in again", exact=True)).to_be_visible()
    b.sign_in(page, email, password)
    b.second_factor(page, secret, step)
    ctx.close()


def unknown_session_restart(run):
    ctx, page = run.context()
    ctx.add_init_script(WATCH_SIGN_IN)
    stand = Stand(page)
    stand.rules = [(anything, typed("stopped", "unknown", 2, "stopped"))]
    page.goto("/")
    b.heading(page, "Temporarily unavailable")
    expect(page.get_by_text("the exchange is restarting", exact=True)).to_be_visible()
    expect(connection(page)).not_to_contain_text("you stay signed in")
    expect(page.locator("body")).not_to_contain_text("you stay signed in")
    never_signed_in(page)
    armed = time.monotonic()
    wait_for(page, "two /v1/status polls after a failed start-up session read",
             lambda: len(entries(stand, "GET", STATUS, armed)) >= 2)
    never_signed_in(page)
    stand.clear()
    b.heading(page, "Sign in")
    ctx.close()


def backs_off(t):
    page, stand = t.page, t.stand
    b.settled(page)
    balance = "/v1/balance"
    stand.rules = [(lambda m, p: m == "GET" and p == balance, typed("unavailable", "unknown", OUTAGE_RETRY_AFTER_S))]
    armed = time.monotonic()
    wait_for(page, "a balance read answered 503 with Retry-After", lambda: len(entries(stand, "GET", balance, armed)) >= 1)
    first = entries(stand, "GET", balance, armed)[0][0]
    wait_for(page, "a balance read after the Retry-After", lambda: len(entries(stand, "GET", balance, armed)) >= 2)
    again = entries(stand, "GET", balance, armed)[1][0]
    others = [e for e in stand.log if first < e[0] < again and trading_read(e[1], e[2])]
    stand.clear()
    if again - first < OUTAGE_RETRY_AFTER_S:
        b.fail(f"after a 503 with Retry-After: {OUTAGE_RETRY_AFTER_S} the page read the balance again {again - first:.2f} s later")
    if others:
        b.fail(f"within a 503's Retry-After the page read its balance, open orders or history: {[e[1:3] for e in others]}")
    expect(connection(page)).to_have_text("")

    b.settled(page)
    stand.rules = [(lambda m, p: m == "GET" and p == balance, typed("unavailable", "unknown", None))]
    armed = time.monotonic()
    wait_for(page, "three balance reads answered 503 with no Retry-After", lambda: len(entries(stand, "GET", balance, armed)) >= 3)
    stand.clear()
    times = [e[0] for e in entries(stand, "GET", balance, armed)[:3]]
    gaps = [times[1] - times[0], times[2] - times[1]]
    if gaps[0] < RETRY_FIRST_S or gaps[1] < 2 * RETRY_FIRST_S:
        b.fail(f"after 503s with no Retry-After the page read again {gaps[0]:.2f} s and {gaps[1]:.2f} s later, not after doubled waits from {RETRY_FIRST_S:.0f} s")
    expect(connection(page)).to_have_text("")

    b.settled(page)
    start = len(t.run.requests)
    stand.rules = [(status_path, typed("resuming", "not_applied", OUTAGE_RETRY_AFTER_S, "resuming")),
                   (order_posts, typed("resuming", "not_applied", OUTAGE_RETRY_AFTER_S)),
                   (reads, typed("resuming", "not_applied", OUTAGE_RETRY_AFTER_S))]
    armed = time.monotonic()
    b.place(page, "buy", "89000.00", "0.0001")
    expect(pending_line(page)).to_contain_text("not confirmed yet")
    wait_for(page, "a resend of an order answered 503 resuming", lambda: len(entries(stand, "POST", "/v1/orders", armed)) >= 2)
    posts = [e[0] for e in entries(stand, "POST", "/v1/orders", armed)]
    polls = [e[0] for e in entries(stand, "GET", STATUS, armed)]
    answered = [a[0] for a in stand.answered if a[1] == "GET" and a[2] == STATUS and a[0] >= armed]
    late = {"left": 1}

    def resuming_once(route):
        if late["left"]:
            late["left"] -= 1
            typed("resuming", "not_applied", OUTAGE_RETRY_AFTER_S)(route)
            stand.clear()
            return
        route.continue_()

    resuming_once.__name__ = "exchange_503"
    stand.rules = [(order_posts, resuming_once)]
    wait_for(page, "a resend answered 503 resuming after /v1/status turned serving", lambda: late["left"] == 0)
    expect(pending_line(page)).to_contain_text("not confirmed yet")
    if posts[1] - posts[0] < OUTAGE_RETRY_AFTER_S:
        b.fail(f"an order answered 503 with Retry-After: {OUTAGE_RETRY_AFTER_S} was resent {posts[1] - posts[0]:.2f} s later")
    waits = [nxt - max((a for a in answered if a <= nxt), default=nxt) for nxt in polls[1:]]
    if len(polls) < 2 or max(waits) > STATUS_POLL_S + DISPATCH_S:
        b.fail(f"while not serving, the page's /v1/status polls waited {[round(w, 2) for w in waits]} s after an answer, over {STATUS_POLL_S:.0f} s")
    expect(b.status_line(page)).to_contain_text("accepted as order")
    expect(pending_line(page)).to_have_text("")
    sent = order_bodies(t, start)
    if len(sent) < 4 or any(body != sent[0] for body in sent):
        b.fail(f"an order answered not_applied was resent with other terms or another client_id: {sent}")


def wakes(t):
    page, stand = t.page, t.stand
    b.settled(page)
    other = t.ctx.new_page()
    other.goto("/")
    b.heading(other, "Trading")
    b.settled(other)
    second = Stand(other)
    rate = {"left": 1}

    def rate_limited(route):
        if rate["left"]:
            rate["left"] -= 1
            route.fulfill(status=429, headers={"Retry-After": str(RATE_RETRY_AFTER_S), "Cache-Control": "no-store"},
                          json={"code": "rate", "message": "too many requests"})
            return
        route.continue_()

    stand.rules = [(lambda m, p: m == "GET" and p.startswith("/v1/history?"), rate_limited)]
    armed = time.monotonic()
    wait_for(page, "a history read answered 429", lambda: rate["left"] == 0)
    limited = [e[0] for e in stand.log if e[0] >= armed and e[2].startswith("/v1/history?")][0]
    start = len(t.run.requests)
    stand.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")),
                   (order_posts, typed("stopped", "unknown", ORDER_RETRY_AFTER_S))]
    b.place(page, "buy", "88000.00", "0.0001")
    expect(pending_line(page)).to_contain_text("not confirmed yet")
    second.rules = [(status_path, typed("stopped", "unknown", 2, "stopped")), (reads, lost(second))]
    expect(connection(other)).to_contain_text("temporarily unavailable")
    hung = []
    second.rules = [(order_posts, held(hung)), *second.rules]
    b.place(other, "buy", "87000.00", "0.0001", settle=False)
    wait_for(other, "the second tab's order in flight to a process that never answers", lambda: len(hung) == 1)
    first_body = order_bodies(t, start)
    flip = time.monotonic()
    if flip > limited + RATE_RETRY_AFTER_S - STATUS_POLL_S - DISPATCH_S:
        b.fail(f"the set-up took {flip - limited:.2f} s after the 429, too long to test that its {RATE_RETRY_AFTER_S} s Retry-After is kept")
    stand.clear()
    second.clear()
    wait_for(page, "the first tab's order resent after serving", lambda: len(entries(stand, "POST", "/v1/orders", flip)) >= 1)
    wait_for(other, "the second tab's order resent after serving", lambda: len(entries(second, "POST", "/v1/orders", flip)) >= 1)
    for name, tab, at in (("the first tab", stand, entries(stand, "POST", "/v1/orders", flip)[0][0]),
                          ("the second tab", second, entries(second, "POST", "/v1/orders", flip)[0][0])):
        polls = [e[0] for e in entries(tab, "GET", STATUS, flip)]
        done = [a[0] for a in tab.answered if a[1] == "GET" and a[2] == STATUS and a[0] >= flip]
        if not polls or not done:
            b.fail(f"{name} resent its order after serving without reading /v1/status")
        after = [d for d in done if d >= polls[0]]
        if not after:
            b.fail(f"{name}'s first /v1/status poll after serving has no answer")
        one_request = after[0] - polls[0]
        if at - flip > STATUS_POLL_S + one_request + DISPATCH_S:
            b.fail(f"{name} resent its pending order {at - flip:.2f} s after /v1/status turned serving, over {STATUS_POLL_S:.0f} s plus one request ({one_request:.2f} s)")
    expect(b.status_line(page)).to_contain_text("accepted as order")
    expect(b.status_line(other)).to_contain_text("accepted as order")
    sent = order_bodies(t, start)
    by_id = {}
    for body in sent:
        by_id.setdefault(body["client_id"], []).append(body)
    if len(by_id) != 2 or any(any(x != group[0] for x in group) for group in by_id.values()):
        b.fail(f"the two pending orders were not each resent on their own client_id with the same terms: {sent}")
    if {body["client_id"] for body in first_body} != set(by_id):
        b.fail(f"a resend after serving carried a client_id the first sends did not: {first_body} then {sent}")
    wait_for(page, "a trading read once the 429's Retry-After has passed",
             lambda: any(trading_read(e[1], e[2]) and e[0] >= limited + RATE_RETRY_AFTER_S for e in stand.log))
    early = [e for e in stand.log if trading_read(e[1], e[2]) and limited < e[0] < limited + RATE_RETRY_AFTER_S]
    if early:
        b.fail(f"the serving transition dropped a 429's Retry-After: {[(round(e[0] - limited, 2), e[2]) for e in early]}")
    other.close()


def tidy(t):
    page = t.page
    b.settled(page)
    b.cancel_all(page)
    expect(b.status_line(page)).to_contain_text("cancelled")
    expect(page.get_by_role("list", name="Open orders").get_by_role("listitem")).to_have_count(0)


CHECKS = [
    ("the_page_keeps_the_session_through_a_restart", keeps_session),
    ("a_restart_whose_status_says_standby_reads_restarting_not_a_standby", restart_words),
    ("an_order_whose_answer_is_lost_stays_pending_on_its_id", lost_order),
    ("a_cancel_whose_answer_is_lost_in_an_outage_is_not_sent_again", lost_cancel),
    ("an_unknown_order_answered_429_on_its_resend_stays_pending_on_its_id", lost_order_rate_limited),
    ("the_page_backs_off_on_5xx_and_honours_retry_after", backs_off),
    ("a_serving_transition_wakes_a_pending_order", wakes),
    ("an_order_answered_429_keeps_its_wait_across_a_serving_transition", rate_kept_on_wake),
    ("a_step_up_whose_session_read_fails_keeps_the_pending_order", step_up_restart),
    ("an_off_chain_answer_keeps_the_pending_order", off_chain_keeps),
    ("retry_inside_a_429_wait_sends_nothing", retry_waits),
]


def checks(browser, repeat=1):
    run = b.Run(browser, None)
    ctx, page = run.context()
    ctx.add_init_script(WATCH_SIGN_IN)
    page.goto("/")
    b.heading(page, "Sign in")
    b.next_account(page)
    b.write(page, page.get_by_role("button", name="Claim faucet"))
    expect(page.get_by_label("USDT available")).to_have_text("10000.000000")
    t = types.SimpleNamespace(run=run, ctx=ctx, page=page, stand=Stand(page), opened=b.session(page)["opened"])
    for round_ in range(repeat):
        for name, fn in CHECKS:
            fn(t)
            b.passed(f"{name} (round {round_ + 1} of {repeat})")
        tidy(t)
    second_factor_restart(t)
    b.passed("the_second_factor_screen_keeps_the_session_through_a_restart")
    expired_code_step(t)
    b.passed("a_code_step_answered_401_session_says_the_sign_in_expired_ends_the_session_and_shows_sign_in")
    start_again_button(t)
    b.passed("the_code_screen_offers_sign_out_and_start_again_and_the_account_signs_in_after_it")
    account_switch(t)
    b.passed("an_account_switch_in_an_outage_sends_no_pending_order")
    case = password_change_elsewhere(t, False)
    b.passed(f"a_password_change_elsewhere_ends_the_session_and_the_page_sends_its_pending_order_no_more ({case})")
    case = password_change_elsewhere(t, True)
    b.passed(f"a_csrf_refresh_answered_401_ends_the_session_and_sends_the_pending_order_no_more ({case})")
    ctx.close()
    unknown_session_restart(run)
    b.passed("a_visitor_who_never_signed_in_is_not_told_they_stay_signed_in: a failed whoami at start-up shows the exchange is restarting with no claim that the visitor stays signed in, no Sign in screen during the outage, and Sign in once the status serves again")
    if CONTRAST.problems or not CONTRAST.count:
        b.fail(f"V4c outage_states_meet_wcag_aa_as_rendered: {CONTRAST.problems[:12] or 'nothing was measured'}")
    b.passed(f"V4c outage_states_meet_wcag_aa_as_rendered: {CONTRAST.count} readings in light and dark; lowest {CONTRAST.summary()}")


def main():
    repeat = int(os.environ.get("FBX_OUTAGE_REPEAT", "1"))
    if repeat < 1:
        b.fail(f"FBX_OUTAGE_REPEAT must be 1 or more, not {repeat}")
    b.ready()
    with sync_playwright() as p:
        browser = p.chromium.launch()
        checks(browser, repeat)
        browser.close()


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        b.fail(f"{type(e).__name__}: {e}")
