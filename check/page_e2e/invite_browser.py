import io
import os
import re
import secrets
import sys
import urllib.parse
from pathlib import Path

import zxingcpp
from PIL import Image
from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b

INVITATION = ("Sign-up is by invitation, and this address cannot sign up. "
              "Check that you typed the exact address you were invited with. "
              "To ask for an invitation, use Send feedback on the sign-in page.")
OUTAGE = "the exchange is not answering; try again shortly"
QR_NAME = "Authenticator key as a QR image"
ISSUER = "FBX"
REGISTRATION = "/auth/self-service/registration?flow="


def registration_answer(r):
    return r.request.method == "POST" and REGISTRATION in r.url


def refused_at_sign_up(page, address):
    page.goto("/")
    b.heading(page, "Sign in")
    b.sign_up_fact(page, "invited")
    page.get_by_role("button", name="Create an account").click()
    b.heading(page, "Sign up")
    b.sign_up_line(page, b.SIGN_UP_LINES["invited"])
    page.get_by_label("Email").fill(address)
    page.get_by_label("Password").fill(secrets.token_urlsafe(18))
    with page.expect_response(registration_answer) as answered:
        page.get_by_role("button", name="Sign up").click()
    answer = answered.value
    body = answer.json()
    if answer.status != 403 or body.get("code") != "invite":
        b.fail(f"the server answered {answer.status} {body} to an address the invite list does not hold, not 403 invite")
    expect(page.get_by_role("alert")).to_have_text(INVITATION)
    b.heading(page, "Sign up")
    b.settled(page)
    if page.get_by_text(OUTAGE).count():
        b.fail("an address the invite list does not hold was told the exchange is not answering")


def uninvited(run, invited):
    ctx, page = run.context()
    local, domain = invited.split("@")
    typo = f"{local[:-1]}{'x' if local[-1] != 'x' else 'y'}@{domain}"
    for address in (f"stranger-{secrets.token_hex(6)}@example.test", typo):
        refused_at_sign_up(page, address)
    ctx.close()
    b.passed("an_uninvited_address_and_a_typo_of_the_invited_one_are_told_sign_up_is_by_invitation_not_that_the_exchange_is_down: "
             "the server's 403 invite shows the invitation words and how to ask, the same for both, and the front and the sign-up screen say it first")


def decoded_uri(image):
    found = zxingcpp.read_barcodes(Image.open(io.BytesIO(image.screenshot())))
    texts = [r.text for r in found if r.format == zxingcpp.BarcodeFormat.QRCode]
    if len(texts) != 1:
        b.fail(f"the Second factor QR code decoded to {texts}, not one key URI")
    return texts[0]


def leaked(run, page, secret):
    needles = {secret, secret.lower(), urllib.parse.quote(secret)}
    places = []
    for r in run.requests:
        sent = " ".join([r.url, r.post_data or "", *r.headers.values()])
        if any(n in sent for n in needles):
            places.append(f"{r.method} {r.url.split('?', 1)[0]}")
    kept = page.evaluate("JSON.stringify([Object.entries(localStorage), Object.entries(sessionStorage), document.cookie])")
    if any(n in kept for n in needles):
        places.append("browser storage")
    if any(n in line for line in run.console for n in needles):
        places.append("the console")
    return places


def invited_enrols_by_qr(run, invited):
    ctx, page = run.context()
    password = secrets.token_urlsafe(18)
    b.sign_up(page, invited, password)
    b.verify(page, b.mail_codes(invited, 1)[-1])
    b.sign_in(page, invited, password)
    b.heading(page, "Second factor")
    secret = page.get_by_label("Authenticator secret").inner_text().strip()
    if not re.fullmatch(r"[A-Z2-7]{16,64}", secret):
        b.fail(f"the second factor screen shows no TOTP secret as text: {secret!r}")
    uri = urllib.parse.urlsplit(decoded_uri(page.get_by_role("img", name=QR_NAME)))
    query = urllib.parse.parse_qs(uri.query)
    got = (uri.scheme, uri.netloc, urllib.parse.unquote(uri.path), query.get("secret"), query.get("issuer"))
    want = ("otpauth", "totp", f"/{ISSUER}:{invited}", [secret], [ISSUER])
    if got != want:
        b.fail(f"the QR code holds {got}, not the key URI {want[:3]} with the shown secret and issuer {ISSUER}")
    link = page.get_by_role("link", name="Open in my authenticator app", exact=True)
    expect(link).to_have_count(0)
    wide = page.viewport_size
    page.set_viewport_size({"width": 390, "height": 844})
    expect(link).to_be_visible()
    if urllib.parse.urlsplit(link.get_attribute("href")) != uri:
        b.fail("the phone's authenticator link does not hold the key URI the QR code holds")
    page.set_viewport_size(wide)
    if page.locator("img").count():
        b.fail("the second factor screen carries an img element")
    step = b.step_after(0)
    page.get_by_label("Code").fill(b.totp(query["secret"][0], step))
    page.get_by_role("button", name="Enrol").click()
    b.heading(page, "Trading")
    places = leaked(run, page, secret)
    if places:
        b.fail(f"the TOTP secret left the page: {places}")
    b.passed("the_listed_address_enrols_with_the_code_from_its_qr_key_uri_and_the_secret_leaves_the_page_in_no_request_or_storage: "
             f"the QR code decodes to otpauth://totp/{ISSUER}:<address> with the shown secret; {len(run.requests)} requests checked")
    return ctx, page


def seal_interval_shown(page):
    want = int(os.environ["FBX_SEAL_INTERVAL_MS"])
    status, markets = b.asked("GET", "/v1/markets")
    if status != 200 or markets.get("seal_interval_ms") != want:
        b.fail(f"/v1/markets answered {status} with seal_interval_ms {markets.get('seal_interval_ms')}, not this stack's {want}")
    seconds = f"{want / 1000:g}"
    words = "1 second" if seconds == "1" else f"{seconds} seconds"
    expect(page.get_by_text(re.compile(re.escape(f", a seal every {words}.") + "$"))).to_be_visible()
    b.passed(f"the_trading_screen_shows_the_seal_interval_the_server_reports: {want} ms is shown as a seal every {words}")


def main():
    invited = os.environ["FBX_INVITED"]
    b.ready()
    with sync_playwright() as p:
        browser = p.chromium.launch()
        run = b.Run(browser, None)
        uninvited(run, invited)
        ctx, page = invited_enrols_by_qr(run, invited)
        seal_interval_shown(page)
        ctx.close()
        b.origins(run)
        browser.close()


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        b.fail(f"{type(e).__name__}: {e}")
