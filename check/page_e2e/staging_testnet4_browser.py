import json
import os
import re
import sys
import time
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b
import funds_browser as fb
import staging_words as w

ASK = Path("/run/staging")
SHOTS = ASK / "shots"
NETWORK = os.environ["FBX_STAGING_NETWORK"]
FINAL = int(os.environ["FBX_STAGING_FINAL"])
HOUSE_READY = os.environ["FBX_STAGING_HOUSE_READY"] == "1"
DEPOSIT_SATS = int(os.environ["FBX_STAGING_DEPOSIT_SATS"])
WITHDRAW_BTC = os.environ["FBX_STAGING_WITHDRAW_BTC"]
CHAIN_WAIT_S = int(os.environ["FBX_STAGING_CHAIN_WAIT_S"])
DEADLINE = int(os.environ["FBX_STAGING_DEADLINE"])
SESSION = ASK / "session.json"
RESUME = json.loads(os.environ.get("FBX_STAGING_RESUME") or "{}")
RUN = os.environ.get("FBX_STAGING_RUN", "")
PLAN = w.resume_plan(RESUME)
ADDRESS = re.compile(r"tb1[02-9ac-hj-np-z]{20,90}")
QR_LABEL = "QR code of your deposit address"
ANSWER_TRIES = 600
POLL_S = 5
STEPS = ["signs_up_verifies_the_email_and_enrols_totp_on_the_page", "the_funds_view_shows_a_testnet4_address_and_its_qr_code",
         "a_real_deposit_counts_its_confirmations_on_the_page_and_is_credited",
         "a_withdrawal_from_the_page_shows_its_txid_counts_confirmations_and_completes"]
outcome = {"steps": [], "deposit": RESUME.get("deposit"), "withdrawal": RESUME.get("withdrawal"), "shots": [], "notes": []}


def save():
    (ASK / "outcome.json.part").write_text(json.dumps(outcome))
    (ASK / "outcome.json.part").replace(ASK / "outcome.json")


def record(name, problems):
    outcome["steps"].append({"name": name, "problems": problems, "at": int(time.time())})
    print(f"{'FAIL' if problems else 'PASS'} {name}{': ' + '; '.join(problems) if problems else ''}", flush=True)
    save()
    return not problems


def shot(page, name):
    path = SHOTS / f"{len(outcome['shots']) + 1:02d}-{name}.png"
    page.screenshot(path=str(path), full_page=True)
    outcome["shots"].append({"file": path.name, "at": int(time.time())})
    save()


def note(text):
    outcome["notes"].append({"at": int(time.time()), "text": text})
    print(f"NOTE {text}", flush=True)
    save()


def ask(do, **fields):
    n = len(list(ASK.glob("ask-*.json")))
    part = ASK / f"ask-{n}.json.part"
    part.write_text(json.dumps({"do": do, **fields}))
    part.replace(ASK / f"ask-{n}.json")
    answer = ASK / f"answer-{n}.json"
    for _ in range(ANSWER_TRIES):
        if answer.is_file():
            got = json.loads(answer.read_text())
            if "error" in got:
                b.fail(f"the host could not {do}: {got['error']}")
            return got
        time.sleep(1)
    b.fail(f"the host did not answer the ask to {do}")


def signed_in(page, creds):
    if page.get_by_role("button", name="Sign out").count():
        return
    note("the page was signed out during the wait; it signs in again with the password and a TOTP code")
    fb.sign_in_again(page, creds)


def address_screen(page):
    region = fb.funds(page)
    try:
        expect(region).to_contain_text(ADDRESS, timeout=120_000)
    except AssertionError:
        return None, [f"the Funds view shows no testnet4 deposit address; it says: {region.inner_text()[:400]!r}"]
    shown = ADDRESS.findall(region.inner_text())
    problems = []
    qr = page.get_by_label(QR_LABEL)
    if not qr.count() or not qr.first.is_visible():
        problems.append("the Funds view shows no QR code of the deposit address")
    api = page.request.get(f"/v1/deposit-address?asset=BTC&network={NETWORK}")
    served = api.json().get("address") if api.status == 200 else None
    if served not in shown:
        problems.append(f"the page shows {shown}, but /v1/deposit-address answers {api.status} {served}")
    return (served if served in shown else (shown or [None])[0]), problems


def watch(page, creds, what, row, read, done, name, step, address, txid=None):
    seen, last, deadline = [], None, time.monotonic() + CHAIN_WAIT_S
    while time.monotonic() < deadline:
        signed_in(page, creds)
        text = row().inner_text() if row().count() else ""
        now = read(text)
        if now is not None and now != last:
            seen.append(now)
            last = now
            shot(page, f"{name}-{'-'.join(str(x) for x in now if not isinstance(x, str) or len(x) < 20)}")
            if done(now):
                return seen, text
        time.sleep(POLL_S)
    shown = txid or next((s[1] for s in reversed(seen) if s[0] in ("sent", "completed")), "not shown")
    raise w.ChainWait(w.chain_wait(step, what, CHAIN_WAIT_S, shown, address))


def stop(page, step, e):
    outcome["chain_wait"] = {"step": step, "message": str(e), "at": int(time.time())}
    shot(page, "chain-wait")
    record(step, [str(e)])


def deposit_journey(page, creds, address):
    prior = RESUME.get("deposit") or {}
    if PLAN["send_deposit"]:
        txid = ask("send", to=address, sats=DEPOSIT_SATS)["txid"]
        outcome["deposit"] = {"address": address, "txid": txid, "sats": DEPOSIT_SATS, "sent_at": int(time.time())}
        save()
    else:
        txid = PLAN["deposit_txid"]
        outcome["deposit"] = prior
        note(f"the evidence holds the deposit {txid} to {address}; it is not sent a second time")
    seen, text = watch(page, creds, "the deposit", lambda: fb.deposit(page, txid), w.deposit_seen,
                       lambda s: s[0] == "credited", "deposit", STEPS[2], address, txid)
    high = max([n for state, n in prior.get("seen") or [] if state == "pending"], default=-1)
    seen = (prior.get("seen") or []) + [s for s in seen if s[0] != "pending" or s[1] > high]
    outcome["deposit"].update({"seen": seen, "credited_at": int(time.time()), "row": text})
    problems = w.counted([n for state, n in seen if state == "pending"], FINAL)
    available = page.get_by_label("BTC available").inner_text().strip()
    outcome["deposit"]["available"] = available
    if w.sats(available) != DEPOSIT_SATS:
        problems.append(f"BTC available shows {available}, not the {DEPOSIT_SATS} sats deposited")
    return problems


def withdrawal_journey(page, creds):
    prior = RESUME.get("withdrawal") or {}
    if PLAN["request_withdrawal"]:
        to = ask("address")["address"]
        signed_in(page, creds)
        fb.review(page, to, WITHDRAW_BTC)
        expect(fb.says(page, fb.confirmation(WITHDRAW_BTC, to))).to_be_visible()
        fb.withdraw(page).get_by_label(fb.TICK, exact=True).check()
        last4 = page.locator("#w-last4")
        if last4.count():
            last4.fill(to[-4:])
        shot(page, "withdraw-confirm")
        ask("intent", handle="withdrawal", to=to, sats=w.sats(WITHDRAW_BTC), run=RUN)
        fb.send(page).click()
        requested = fb.withdraw(page).get_by_text(fb.REQUESTED)
        expect(requested).to_be_visible(timeout=120_000)
        wid = int(re.search(r"number ([0-9]+)", requested.inner_text()).group(1))
        outcome["withdrawal"] = {"id": wid, "to": to, "btc": WITHDRAW_BTC, "requested_at": int(time.time())}
        shot(page, "withdraw-requested")
    else:
        wid, to = PLAN["withdrawal_id"], prior.get("to")
        outcome["withdrawal"] = prior
        note(f"the evidence holds the withdrawal {wid}; it is not requested a second time")
    seen, text = watch(page, creds, "the withdrawal", lambda: fb.wrow(page, wid), w.withdrawal_seen,
                       lambda s: s[0] in ("completed", "ended"), "withdrawal", STEPS[3], to)
    high = max([s[2] for s in prior.get("seen") or [] if s[0] == "sent"], default=-1)
    seen = (prior.get("seen") or []) + [s for s in seen if s[0] != "sent" or s[2] > high]
    outcome["withdrawal"].update({"seen": seen, "row": text, "ended_at": int(time.time())})
    problems, reason = w.withdrawal_outcome(seen)
    if reason:
        outcome["withdrawal"]["reason"] = reason
        note(reason)
    if not problems:
        outcome["withdrawal"]["txid"] = seen[-1][1]
    save()
    return problems


def main():
    SHOTS.mkdir(exist_ok=True)
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        ctx = browser.new_context(base_url=b.BASE, viewport={"width": 1280, "height": 900})
        page = ctx.new_page()
        page.set_default_timeout(b.WAIT_MS)
        page.goto("/")
        try:
            if SESSION.is_file():
                creds = json.loads(SESSION.read_text())
                fb.sign_in_again(page, creds)
                note("the evidence's session signs in again as the same account")
            else:
                creds = fb.make_account(page)
            creds["account"] = b.session(page)["account"]
            outcome["account"] = creds["account"]
            SESSION.write_text(json.dumps(creds))
            os.chmod(SESSION, 0o600)
            trouble = w.binding_problems(RESUME.get("binding") or {}, RUN, creds["account"], None)
            if trouble:
                record(STEPS[0], trouble)
                browser.close()
                sys.exit(1)
            shot(page, "signed-in")
            record(STEPS[0], [])
        except Exception as e:
            record(STEPS[0], [str(e)[:600]])
            sys.exit(1)
        address, problems = address_screen(page)
        shot(page, "deposit-address")
        outcome["deposit_address"] = address
        trouble = w.binding_problems(RESUME.get("binding") or {}, RUN, creds["account"], address)
        record(STEPS[1], problems + trouble)
        if trouble:
            browser.close()
            sys.exit(1)
        if address is not None:
            ask("bind", account=creds["account"], address=address)
        if not HOUSE_READY or address is None:
            note("the house is not funded, so the journey stops before the deposit")
            browser.close()
            return
        if w.step_done(RESUME, STEPS[2]):
            record(STEPS[2], [])
            note(f"the evidence holds the deposit {PLAN['deposit_txid']} to {PLAN['deposit_address']}; it is not sent a second time")
        else:
            late = w.short_of_time(DEADLINE, int(time.time()), 2 * CHAIN_WAIT_S)
            if late:
                record(STEPS[2], late)
                sys.exit(1)
            try:
                record(STEPS[2], deposit_journey(page, creds, address))
            except w.ChainWait as e:
                stop(page, STEPS[2], e)
                browser.close()
                sys.exit(w.CHAIN_WAIT_EXIT)
            except Exception as e:
                shot(page, "deposit-stopped")
                if outcome["deposit"]:
                    note(w.abort_note(outcome["deposit"]))
                record(STEPS[2], [str(e)[:600]])
                sys.exit(1)
        if w.step_done(RESUME, STEPS[3]):
            record(STEPS[3], [])
            note(f"the evidence holds the withdrawal {PLAN['withdrawal_id']}; it is not requested a second time")
        else:
            late = w.short_of_time(DEADLINE, int(time.time()), CHAIN_WAIT_S)
            if late:
                record(STEPS[3], late)
                sys.exit(1)
            try:
                record(STEPS[3], withdrawal_journey(page, creds))
            except w.ChainWait as e:
                stop(page, STEPS[3], e)
                browser.close()
                sys.exit(w.CHAIN_WAIT_EXIT)
            except Exception as e:
                shot(page, "withdrawal-stopped")
                record(STEPS[3], [str(e)[:600]])
                sys.exit(1)
        SESSION.write_text(json.dumps(creds))
        os.chmod(SESSION, 0o600)
        browser.close()


if __name__ == "__main__":
    main()
