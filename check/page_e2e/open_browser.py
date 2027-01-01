import os
import re
import secrets
import sys
import urllib.parse
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b

SHOTS = Path("/shots")
SIZES = {"desktop": {"width": 1280, "height": 900}, "phone": {"width": 390, "height": 800}}
LINE = "Test money only, no real funds."
TERMS_LINK = "What we keep and how to ask for deletion"
TERMS_WORDS = [
    "All money here is test money",
    "no real funds",
    "Who runs this",
    "Rahul Gurjar",
    "Australia",
    "balances may be reset",
    "your email address",
    "password, kept only as a salted hash",
    "second-factor key",
    "your orders and trades",
    "your IP address, in server logs",
    "the IP addresses each of your API keys was used from",
    "I did not sign up",
    "If you are not signed in, write your email address in the message",
    "Send feedback",
]
SIGN_UP_REFUSED = "too many sign-ups from your network; try again in an hour"
SENT = "thank you; your feedback was sent"
MARKUP_REFUSED = "feedback cannot contain < or > or control characters"
REGISTRATION = "/auth/self-service/registration?flow="
HINT = "You are not signed in. If you want an answer, include your email address."
OUTAGE = "the exchange is not answering; try again shortly"
STEPS = ["Type the code we send to your email.", "Sign in, add the key we show you to your app, and type the 6-digit code the app makes.",
         "Get test money.", "Place your first order."]
FOOT = {"API docs": "/docs/index.html", "API description": "/openapi.json", "For agents and bots": "/agents/index.html", "Summary for AI agents": "/llms.txt", "Terms": "/terms/index.html"}


def shoot(page, name):
    for size, box in SIZES.items():
        page.set_viewport_size(box)
        page.screenshot(path=str(SHOTS / f"open-signup-{name}-{size}.png"), full_page=True)
    page.set_viewport_size(SIZES["desktop"])


def sign_up_screen(page):
    page.goto("/")
    b.heading(page, "Sign in")
    b.sign_up_fact(page, "open")
    page.get_by_role("button", name="Create an account").click()
    b.heading(page, "Sign up")
    b.sign_up_line(page, b.SIGN_UP_LINES["open"])


def terms_line_and_page(run):
    ctx, page = run.context()
    sign_up_screen(page)
    expect(page.get_by_text(LINE)).to_be_visible()
    link = page.get_by_role("link", name=TERMS_LINK)
    expect(link).to_be_visible()
    if link.bounding_box()["y"] >= page.get_by_label("Email").bounding_box()["y"]:
        b.fail("the test-money line and its link are shown below the sign-up form, not before it")
    steps = [" ".join(t.split()) for t in page.get_by_role("note", name="Before you sign up").get_by_role("listitem").all_inner_texts()]
    if steps != STEPS:
        b.fail(f"the sign-up screen names the steps {steps}, not {STEPS}")
    shoot(page, "signup")
    link.click()
    b.heading(page, "About this test")
    text = page.locator("main").inner_text()
    missing = [w for w in TERMS_WORDS if w not in text]
    if missing:
        b.fail(f"the terms page does not say: {missing}")
    if "We cannot reply" in text:
        b.fail("the terms page tells a visitor who is not signed in to tick a box that is not there")
    if page.locator("script").count():
        b.fail("the terms page carries a script")
    shoot(page, "terms")
    page.get_by_role("link", name="Back to the exchange").click()
    b.heading(page, "Sign in")
    ctx.close()
    b.passed(f"the_sign_up_screen_shows_the_test_money_line_before_its_form_and_links_a_plain_terms_page: {len(text.split())} words")


def plain_links(run):
    ctx, page = run.context(java_script_enabled=False)
    page.goto("/")
    said = re.findall(r"<noscript>(.*?)</noscript>", page.request.get("/").text(), re.S)
    if len(said) != 1 or "This page needs JavaScript." not in said[0]:
        b.fail(f"the served page has no one noscript block that says it needs JavaScript: {said}")
    spare = {name: path for path, name in re.findall(r'<a class="touch" href="([^"?]+)[^"]*">([^<]+)</a>', said[0])}
    if spare != FOOT:
        b.fail(f"the noscript block links {spare}, not {FOOT}")
    foot = page.get_by_role("contentinfo")
    for name, path in FOOT.items():
        href = foot.get_by_role("link", name=name, exact=True).get_attribute("href")
        if href.partition("?")[0] != path or page.request.get(href).status != 200:
            b.fail(f"with scripts off the {name} link goes to {href}, not a 200 at {path}")
    about = page.locator("meta[name=description]").get_attribute("content")
    shared = [page.locator(f"meta[property='og:{name}']").get_attribute("content") for name in ("title", "description")]
    if "test money only" not in about.lower() or not shared[0] or shared[1] != about:
        b.fail(f"the page's description is {about!r} and its Open Graph title and description are {shared}")
    ctx.close()
    b.passed("with_scripts_off_the_page_says_so_and_links_the_docs_the_description_the_summary_and_the_terms")


def key_on_the_same_phone(ctx, page, email, secret):
    ctx.grant_permissions(["clipboard-read", "clipboard-write"], origin=b.BASE)
    link = page.get_by_role("link", name="Open in my authenticator app", exact=True)
    expect(link).to_have_count(0)
    page.set_viewport_size(SIZES["phone"])
    expect(link).to_be_visible()
    want = f"otpauth://totp/FBX:{urllib.parse.quote(email, safe='')}?secret={secret}&issuer=FBX"
    if link.get_attribute("href") != want:
        b.fail("the phone's authenticator link does not hold this account's key URI")
    page.get_by_role("button", name="Copy key", exact=True).click()
    expect(page.get_by_role("button", name="Copied", exact=True)).to_be_visible()
    if page.evaluate("navigator.clipboard.readText()") != secret:
        b.fail("Copy key did not copy the key shown")
    kept = page.evaluate("JSON.stringify([Object.entries(localStorage), Object.entries(sessionStorage), document.cookie])")
    if secret in kept:
        b.fail("the authenticator key is in the browser's storage")
    shoot(page, "second-factor")
    b.passed("on_a_phone_the_authenticator_key_opens_in_an_app_by_link_or_is_copied_and_the_page_stores_it_nowhere")


def enrolled(run, email, phone=False):
    ctx, page = run.context()
    password = secrets.token_urlsafe(18)
    b.sign_up(page, email, password)
    b.verify(page, b.mail_codes(email, 1)[-1])
    b.sign_in(page, email, password)
    b.heading(page, "Second factor")
    secret = page.get_by_label("Authenticator secret").inner_text().strip()
    if phone:
        key_on_the_same_phone(ctx, page, email, secret)
    page.get_by_label("Code").fill(b.totp(secret, b.step_after(0)))
    page.get_by_role("button", name="Enrol").click()
    b.heading(page, "Trading")
    if phone:
        page.set_viewport_size(SIZES["phone"])
        expect(page.get_by_role("button", name="Get test money", exact=True)).to_be_visible()
        shoot(page, "first-trade")
        if any(secret in line for line in run.console):
            b.fail("the authenticator key is in the console")
    return ctx, page


def feedback_form(page):
    b.heading(page, "Send feedback")
    box = page.get_by_label("Your feedback")
    if box.get_attribute("maxlength") != "2000":
        b.fail(f"the feedback box allows {box.get_attribute('maxlength')} characters, not 2000")
    return box


def refused_markup(page):
    box = feedback_form(page)
    box.fill("see <b>this</b>")
    page.get_by_role("button", name="Send", exact=True).click()
    expect(page.get_by_role("alert")).to_have_text(MARKUP_REFUSED)
    b.heading(page, "Send feedback")
    box.fill("")


def signed_in_feedback(page, words):
    b.show(page, "Account")
    page.get_by_role("button", name="Send feedback").click()
    box = feedback_form(page)
    refused_markup(page)
    box.fill(words)
    page.get_by_label("You may reply to my account email").check()
    shoot(page, "feedback-signed-in")
    page.get_by_role("button", name="Send", exact=True).click()
    b.heading(page, "Trading")
    expect(page.locator("#status")).to_have_text(SENT)
    expect(page.get_by_role("navigation", name="Views").get_by_role("link", name="Account", exact=True)).to_have_attribute(
        "aria-current", "page")
    b.passed("a_signed_in_tester_sends_feedback_from_the_account_view_with_the_reply_tick_and_returns_to_it")


def signed_out_feedback(run, words):
    ctx, page = run.context()
    page.goto("/")
    b.heading(page, "Sign in")
    page.get_by_role("button", name="Send feedback").click()
    box = feedback_form(page)
    if page.get_by_label("You may reply to my account email").count():
        b.fail("a signed-out visitor is offered a reply to an account email they do not have")
    expect(page.get_by_text(HINT, exact=True)).to_be_visible()
    shoot(page, "feedback-signed-out")
    box.fill(words)
    page.get_by_role("button", name="Send", exact=True).click()
    b.heading(page, "Sign in")
    expect(page.locator("#status")).to_have_text(SENT)
    ctx.close()
    b.passed("a_visitor_who_is_not_signed_in_sends_feedback_from_the_sign_in_page_and_returns_to_it")


def sign_up_refused(run, taken):
    ctx, page = run.context()
    sign_up_screen(page)
    page.get_by_label("Email").fill(f"late-{secrets.token_hex(6)}@example.test")
    page.get_by_label("Password").fill(secrets.token_urlsafe(18))
    with page.expect_response(lambda r: r.request.method == "POST" and REGISTRATION in r.url) as answered:
        page.get_by_role("button", name="Sign up").click()
    answer = answered.value
    body = answer.json()
    if answer.status != 429 or body.get("code") != "signup_rate":
        b.fail(f"sign-up number {taken + 1} from one network answered {answer.status} {body}, not 429 signup_rate")
    expect(page.get_by_role("alert")).to_have_text(SIGN_UP_REFUSED)
    b.heading(page, "Sign up")
    b.settled(page)
    if page.get_by_text(OUTAGE).count():
        b.fail("a network over its sign-up limit was told the exchange is not answering")
    shoot(page, "signup-refused")
    ctx.close()
    b.passed(f"one_network_over_its_hourly_sign_up_limit_is_told_so_in_plain_words_after_{taken}_sign_ups")


def main():
    b.ready()
    words = f"The funds view took long to load {secrets.token_hex(4)}."
    visitor = f"A visitor's note {secrets.token_hex(4)}."
    with sync_playwright() as p:
        browser = p.chromium.launch()
        run = b.Run(browser, None)
        terms_line_and_page(run)
        plain_links(run)
        stranger = f"stranger-{secrets.token_hex(6)}@example.test"
        ctx, page = enrolled(run, stranger, phone=True)
        b.passed("an_address_no_list_holds_signs_up_verifies_by_emailed_code_and_enrols_the_second_factor_with_open_registration_on")
        signed_in_feedback(page, words)
        ctx.close()
        signed_out_feedback(run, visitor)
        taken = 1
        for _ in range(int(os.environ["FBX_OPEN_SIGN_UPS_BEFORE_REFUSAL"]) - 1):
            ctx, page = run.context()
            b.sign_up(page, f"more-{secrets.token_hex(6)}@example.test", secrets.token_urlsafe(18))
            ctx.close()
            taken += 1
        sign_up_refused(run, taken)
        (SHOTS / "words.txt").write_text(f"{words}\n{visitor}\n")
        b.origins(run)
        browser.close()


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        b.fail(f"{type(e).__name__}: {e}")
