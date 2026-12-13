import json
import os
import re
import sys
import time
from decimal import Decimal
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b
import funds_browser as fb

ASK = Path("/run/staging")
NETWORK = os.environ["FBX_STAGING_NETWORK"]
FINAL = int(os.environ["FBX_STAGING_FINAL"])
DEPOSIT_SATS = 40000
OVER_CAP_SATS = int(os.environ["FBX_STAGING_OVER_CAP_SATS"])
WITHDRAW_BTC = "0.0002"
HELD = "The coins are held, not lost; contact us and the operators will credit them or send them back."
ADDRESS = re.compile(r"\b(?:bcrt1|tb1)[02-9ac-hj-np-z]{20,90}\b")
ANSWER_TRIES = 600
READ_TRIES = 180
outcome = {"steps": [], "deposit": None, "over_cap": None, "withdrawal": None}


def record(name, problems):
    outcome["steps"].append({"name": name, "problems": problems})
    print(f"{'FAIL' if problems else 'PASS'} {name}{': ' + '; '.join(problems) if problems else ''}", flush=True)
    (ASK / "outcome.json.part").write_text(json.dumps(outcome))
    (ASK / "outcome.json.part").replace(ASK / "outcome.json")
    return not problems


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


def read(page, path):
    answer = page.request.get(path)
    if answer.status != 200:
        raise AssertionError(f"GET {path} answered {answer.status}: {answer.text()[:300]}")
    return answer.json()


def until(what, probe):
    last = None
    for _ in range(READ_TRIES):
        last = probe()
        if last is not None and last is not False:
            return last
        time.sleep(1)
    raise AssertionError(f"{what} did not happen in {READ_TRIES} reads")


def page_shows_an_address(page):
    region = fb.funds(page)
    try:
        expect(region).to_contain_text(ADDRESS, timeout=60_000)
        return []
    except AssertionError:
        return [f"the Funds view shows no deposit address for {NETWORK}; it says: {region.inner_text()[:400]!r}"]


def no_claim_faucet(page):
    b.show(page, "Trade")
    markets = read(page, "/v1/markets")
    problems = []
    if markets.get("mode") != "certification":
        problems.append(f"the market's mode is {markets.get('mode')!r}, not a certification journal")
    if markets.get("faucet") is not False:
        problems.append(f"the market offers a faucet ({markets.get('faucet')!r}) that no house on this journal can pay")
    if page.get_by_role("button", name="Claim faucet").count():
        problems.append("the page shows a Claim faucet button")
    return problems


def readable(page, path):
    try:
        return read(page, path)
    except AssertionError:
        return None


def after_reload(page, txid, amount, before):
    problems = []
    expect(fb.deposit(page, txid)).to_contain_text(HELD)
    expect(fb.deposit(page, txid)).to_contain_text(f"{amount} BTC")
    found = next((d for d in (read(page, "/v1/deposits").get("deposits") or []) if d.get("txid") == txid), None)
    if found is None or (found.get("state"), found.get("reason")) != ("suspense", "over_limit"):
        problems.append(f"the signed-in API row after the reload is {found!r}, not a suspense over_limit deposit")
    available = read(page, "/v1/balance")["btc_available"]
    if available != before:
        problems.append(f"BTC available after the reload is {available}, not the unchanged {before}")
    return problems


def over_cap_arrival(page):
    shown = until("a ready deposit address", lambda: (lambda v: v if v.get("state") == "ready" and v.get("address") else None)(
        read(page, f"/v1/deposit-address?asset=BTC&network={NETWORK}")))
    before = read(page, "/v1/balance")["btc_available"]
    txid = ask("send", to=shown["address"], sats=OVER_CAP_SATS)["txid"]
    ask("mine", blocks=FINAL)
    def row():
        for d in read(page, "/v1/deposits").get("deposits") or []:
            if d.get("txid") == txid:
                return d
        return None
    held = until("the over-cap deposit in suspense", lambda: (lambda v: v if v and v.get("state") == "suspense"
                                                               and v.get("reason") == "over_limit" else None)(row()))
    outcome["over_cap"] = {"txid": txid, "amount": held["amount"], "reason": held["reason"], "state": held["state"]}
    problems = []
    if int(Decimal(held["amount"]) * 100_000_000) != OVER_CAP_SATS:
        problems.append(f"the signed-in API row says {held['amount']} BTC, not {OVER_CAP_SATS} sats")
    after = read(page, "/v1/balance")["btc_available"]
    outcome["over_cap"]["available"] = after
    if after != before:
        problems.append(f"BTC available went {before} to {after}; a held deposit must not move it")
    row_at = fb.deposit(page, txid)
    expect(row_at).to_contain_text(f"{held['amount']} BTC")
    expect(row_at).to_contain_text("over the deposit limit")
    expect(row_at).to_contain_text(HELD)
    page.reload()
    b.show(page, "Funds")
    problems += after_reload(page, txid, held["amount"], before)
    page.screenshot(path=str(ASK / "over-cap.png"))
    ask("restart")
    until("the deposits read after the exchange restarts", lambda: readable(page, "/v1/deposits"))
    page.reload()
    b.show(page, "Funds")
    problems += after_reload(page, txid, held["amount"], before)
    page.screenshot(path=str(ASK / "over-cap-restart.png"))
    problems += [f"after the restart, {p}" for p in no_claim_faucet(page)]
    outcome["over_cap"]["screenshot"] = "over-cap.png"
    outcome["over_cap"]["restart_screenshot"] = "over-cap-restart.png"
    other_ctx = page.context.browser.new_context(base_url=b.BASE)
    try:
        other = other_ctx.new_page()
        other.goto("/")
        fb.make_account(other)
        seen = read(other, "/v1/deposits")
        if any(d.get("txid") == txid for d in (seen.get("deposits") or []) + (seen.get("pending") or [])):
            problems.append("another account's signed-in deposit list shows the held deposit")
        b.show(other, "Funds")
        if txid in other.locator("body").inner_text():
            problems.append("another account's page shows the held deposit")
    finally:
        other_ctx.close()
    return problems


def deposit_journey(page):
    shown = until("a ready deposit address", lambda: (lambda v: v if v.get("state") == "ready" and v.get("address") else None)(
        read(page, f"/v1/deposit-address?asset=BTC&network={NETWORK}")))
    address = shown["address"]
    txid = ask("send", to=address, sats=DEPOSIT_SATS)["txid"]
    outcome["deposit"] = {"address": address, "txid": txid}
    seen = []
    for height in range(1, FINAL):
        ask("mine", blocks=1)
        def pending_count():
            for p in read(page, "/v1/deposits").get("pending") or []:
                if p.get("txid") == txid and p.get("confirmations") == height:
                    return height
            return None
        seen.append(until(f"the deposit pending with {height} confirmations", pending_count))
    ask("mine", blocks=1)
    def credited():
        for d in read(page, "/v1/deposits").get("deposits") or []:
            if d.get("txid") == txid and d.get("state") == "credited":
                return d
        return None
    until("the deposit credited", credited)
    balance = read(page, "/v1/balance")
    problems = [] if seen == list(range(1, FINAL)) else [f"the pending count went {seen}, not 1 to {FINAL - 1}"]
    if balance.get("btc_available") != str(DEPOSIT_SATS):
        problems.append(f"btc_available is {balance.get('btc_available')}, not {DEPOSIT_SATS}")
    return problems


def withdrawal_journey(page):
    to = ask("address")["address"]
    csrf = b.session(page)["csrf"]
    answer = page.request.post("/v1/withdrawals", data=json.dumps({"asset": "BTC", "network": NETWORK, "to": to, "amount": WITHDRAW_BTC,
                                                                  "client_id": 1}),
                               headers={"Content-Type": "application/json", "Origin": b.BASE, "X-CSRF-Token": csrf})
    if answer.status not in (200, 201):
        return [f"POST /v1/withdrawals at AAL2 answered {answer.status}: {answer.text()[:400]}"]
    wid = answer.json()["id"]
    outcome["withdrawal"] = {"id": wid, "to": to}
    def row():
        for w in read(page, "/v1/withdrawals?limit=100").get("withdrawals") or []:
            if w.get("id") == wid:
                return w
        return None
    def sent():
        w = row()
        return next((a for a in (w or {}).get("attempts") or [] if a.get("txid")), None)
    attempt = until("the withdrawal's transaction", sent)
    outcome["withdrawal"]["txid"] = attempt["txid"]
    ask("mine", blocks=1)
    until("one confirmation of the withdrawal", lambda: (lambda a: a if a and a.get("confirmations") == 1 else None)(sent()))
    ask("mine", blocks=FINAL)
    done = until("the withdrawal completed", lambda: (lambda w: w if w and w.get("state") == "completed" else None)(row()))
    landed = [a for a in done.get("attempts") or [] if a.get("block")]
    problems = [] if landed and landed[0]["txid"] == attempt["txid"] else [f"the completed withdrawal's attempts are {done.get('attempts')}"]
    outcome["withdrawal"]["completed"] = done
    return problems


def main():
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        ctx = browser.new_context(base_url=b.BASE)
        page = ctx.new_page()
        page.set_default_timeout(b.WAIT_MS)
        page.goto("/")
        try:
            fb.make_account(page)
            record("signs_up_verifies_the_email_and_enrols_totp_on_the_page", [])
        except Exception as e:
            record("signs_up_verifies_the_email_and_enrols_totp_on_the_page", [str(e)[:600]])
            sys.exit(1)
        try:
            record("custody_staging_has_no_claim_faucet", no_claim_faucet(page))
        except Exception as e:
            record("custody_staging_has_no_claim_faucet", [str(e)[:600]])
        record("the_funds_view_shows_a_real_deposit_address", page_shows_an_address(page))
        try:
            record("a_real_deposit_counts_its_confirmations_and_is_credited_after_final", deposit_journey(page))
        except Exception as e:
            record("a_real_deposit_counts_its_confirmations_and_is_credited_after_final", [str(e)[:600]])
            sys.exit(1)
        try:
            record("over_cap_arrival_remains_visible_after_reload", over_cap_arrival(page))
        except Exception as e:
            record("over_cap_arrival_remains_visible_after_reload", [str(e)[:600]])
            sys.exit(1)
        try:
            record("a_withdrawal_at_aal2_is_sent_confirmed_and_completed_with_its_txid", withdrawal_journey(page))
        except Exception as e:
            record("a_withdrawal_at_aal2_is_sent_confirmed_and_completed_with_its_txid", [str(e)[:600]])
            sys.exit(1)
        browser.close()


if __name__ == "__main__":
    main()
