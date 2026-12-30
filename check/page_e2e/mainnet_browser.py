import datetime
import json
import re
import ssl
import sys
import threading
import types
import urllib.error
import urllib.request
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

sys.path.insert(0, str(Path(__file__).resolve().parent))
import browser as b
import custody_driver as cd

FUNDS = Path("/run/funds")
SHOTS = Path("/shots")
HOST = "exchange"
VERIFIER_PORT = 9445
RAIL = "BTC/bitcoin"
SEAT = "0000000000000000000000000000a001"
VIEWS = ["Trade", "Orders", "History", "Funds", "Account"]
NEVER = ["TEST MONEY", "testnet", "Testnet", "faucet", "Faucet"]
DEPOSIT_H = "Deposit BTC on Bitcoin mainnet"
WITHDRAW_H = "Withdraw BTC on Bitcoin mainnet"
REAL_DEPOSIT = "Send only BTC on the Bitcoin network to this address. Coins sent on another network are lost."
REAL_OWNERS = "Withdrawals go only to a wallet on the owner's list. A wallet added to the list can be used 24 hours later."
USDT_LINE = "USDT on Ethereum is not open on this page yet."
FINALITY = "Credited after 6 confirmations."
FEE = "Fee: 0 BTC. The exchange pays the network fee."
NEW_ADDRESS = "This is a new address. Type its last 4 characters to confirm."
TICK = "This address is from my own wallet"
TO_LABEL = "Address (Bitcoin mainnet)"
AMOUNT_LABEL = "Amount (BTC)"
TESTNET_ADDRESS = "This is a test-network address. Only Bitcoin mainnet addresses are taken here."
LEGACY = "Use a bc1 address: older Bitcoin address types are not taken here."
INVALID = "This is not a Bitcoin mainnet address."
OFF_LIST = "This address is not on the owner's wallet list, or was added less than 24 hours ago."
PAUSED = "Bitcoin mainnet is paused: deposits are not credited and withdrawals are not sent until it resumes."
AMBIGUOUS = ("Under review: custody reported this withdrawal as failed, but we could not confirm it. The amount stays held until "
             "the operators check the chain. It is not lost.")
FRESH_BC1 = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
TB1 = "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx"
LEGACY_1 = "1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2"
SIZES = {"desktop": {"width": 1440, "height": 900}, "phone": {"width": 390, "height": 844}}
CHECKPOINT_EVERY_S = 20
SEAL_WAIT_MS = 150_000
OPERATOR_NOTE = ("The exchange's operator runs a bot that places test orders on both sides, priced from Coinbase and checked against Kraken. "
                 "It trades as an ordinary account on test funds, can set the batch price, and may trade with you. "
                 "It can stop at any time; liquidity is never guaranteed.")
OUTSIDE_LINE = re.compile(r"^Outside price( \d+\.\d\d USDT, \d seconds? ago| not current|: none now)\.$")


def journal():
    return [json.loads(line) for line in json.loads((FUNDS / "mainnet-lines.json").read_text())]


def kind(records, name):
    return [r for r in records if r["kind"] == name]


def btc(sats):
    whole, frac = divmod(sats, 100_000_000)
    return f"{whole}.{frac:08d}"


def post_checkpoints(stop):
    point = json.loads((FUNDS / "checkpoint.json").read_text())
    ctx = ssl.create_default_context(cafile=str(FUNDS / "ca.pem"))
    ctx.load_cert_chain(str(FUNDS / "verifier.pem"), str(FUNDS / "verifier.key"))
    while not stop.is_set():
        at = (datetime.datetime.now(datetime.UTC) - datetime.timedelta(seconds=1)).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
        body = json.dumps({**point, "verified_at": at}).encode()
        req = urllib.request.Request(f"https://{HOST}:{VERIFIER_PORT}/internal/v1/verified_run", data=body, method="POST",
                                     headers={"Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(req, context=ctx, timeout=cd.CALL_TIMEOUT_S) as r:
                if r.status != 200:
                    print(f"NOTE: the verifier checkpoint answered {r.status}", flush=True)
        except urllib.error.HTTPError as e:
            print(f"NOTE: the verifier checkpoint answered {e.code}: {e.read()[:300]!r}", flush=True)
        except OSError as e:
            print(f"NOTE: the verifier checkpoint failed: {e}", flush=True)
        stop.wait(CHECKPOINT_EVERY_S)


def check(t, name, fn):
    try:
        fn(t)
    except SystemExit as e:
        t.failed.append(name)
        print(f"FAIL: {name}: {e}", flush=True)
        return
    except Exception as e:
        t.failed.append(name)
        print(f"FAIL: {name}: {type(e).__name__}: {str(e)[:2000]}", flush=True)
        return
    print(f"PASS: {name}", flush=True)


def funds(page):
    return page.get_by_role("region", name="Funds", exact=True)


def withdraw(page):
    return page.get_by_role("region", name="Withdraw")


def body_text(page):
    return page.locator("body").inner_text()


def no_test_words(page, where):
    text = body_text(page)
    found = [w for w in NEVER if w in text]
    if found:
        sys.exit(f"{where} shows {found}")


def label_and_no_faucet(t):
    page = t.page
    pill = page.locator("header #money")
    expect(pill).to_have_text("REAL MONEY")
    expect(pill).to_have_class("pill-real")
    b.show(page, "Trade")
    expect(page.get_by_role("button", name="Claim faucet")).to_have_count(0)


def outside_price_and_no_operator_note(t):
    page = t.page
    b.show(page, "Trade")
    expect(page.get_by_role("region", name="Operator test liquidity", exact=True)).to_have_count(0)
    expect(page.get_by_text(OPERATOR_NOTE, exact=True)).to_have_count(0)
    expect(page.locator("#p-outside")).to_have_text(OUTSIDE_LINE)
    b.show(page, "Funds")


def views(page):
    names = page.get_by_role("navigation", name="Views").first.get_by_role("link").all_inner_texts()
    shown = [v for v in VIEWS if v in [n.strip() for n in names]]
    if not shown:
        sys.exit(f"the page shows no view link: {names}")
    return shown


def no_test_wording_on_any_view(t):
    page = t.page
    for view in views(page):
        b.show(page, view)
        page.wait_for_timeout(300)
        no_test_words(page, f"the {view} view")
    b.show(page, "Funds")


def funds_rails_in_words(t):
    page = t.page
    b.show(page, "Funds")
    region = funds(page)
    for text in (DEPOSIT_H, WITHDRAW_H):
        expect(region.get_by_role("heading", name=text, exact=True)).to_be_visible()
    for text in (REAL_DEPOSIT, REAL_OWNERS, USDT_LINE):
        expect(region.get_by_text(text, exact=True)).to_be_visible()


def deposit_address_and_finality(t):
    page = t.page
    address = kind(t.records, "deposit_address")[0]["body"]["address"]
    region = funds(page)
    expect(region.get_by_label("Your deposit address", exact=True)).to_have_text(address)
    expect(region.get_by_text(FINALITY, exact=True)).to_be_visible()


def expected_limits(records, today, extra=0):
    limits = [r["body"]["limits"]["BTC"] for r in records if r["kind"] in ("launch", "limits_changed")][-1]
    mine = sum(int(r["body"]["amount"]) for r in kind(records, "withdrawal_requested")
               if r["account"] == SEAT and r["body"]["rail"] == RAIL and r["time"][:10] == today) + extra
    everyone = sum(int(r["body"]["amount"]) for r in kind(records, "withdrawal_requested")
                   if r["body"]["rail"] == RAIL and r["time"][:10] == today) + extra
    return btc(int(limits["day"]) - mine), btc(int(limits["exchange_day"]) - everyone)


LIMITS = re.compile(r"^At least 0\.00010000 BTC\. On (\d{4}-\d\d-\d\d) \(UTC\) you can withdraw up to (\d+\.\d{8}) BTC more; the exchange "
                    r"as a whole up to (\d+\.\d{8}) BTC more\. As of \d\d:\d\d:\d\d UTC\. " + re.escape(FEE) + "$")


def limits_say(page, records, extra=0):
    line = page.get_by_label("Withdrawal limits")
    expect(line).to_have_text(LIMITS)
    for _ in range(30):
        found = LIMITS.match(line.inner_text())
        if found and found.group(2, 3) == expected_limits(records, found.group(1), extra):
            return
        page.wait_for_timeout(2000)
    sys.exit(f"the limit line reads {line.inner_text()!r}; for its day the journal gives {expected_limits(records, found.group(1), extra) if found else None}")


def limits_today(t):
    limits_say(t.page, t.records)


UNKNOWN_STATUS = "Received, not credited: it came from a wallet that is not on the owner's list. Contact us."
RAW_KIND = re.compile(r"\b[a-z]+_[a-z_]+\b")
BTC_FIXED = re.compile(r"^\d+\.\d{8}$")
USDT_FIXED = re.compile(r"^\d+\.\d{6}$")


def short(full):
    return f"{full[:8]}…{full[-8:]}"


def rows(page, name):
    return page.get_by_role("list", name=name).locator("li.funds-row")


def cell(row, name):
    shown = f"[data-cell={name}] summary" if name in ("id", "to") else f"[data-cell={name}]"
    return row.locator(shown)


def row_with(page, name, **cells):
    found = rows(page, name)
    for key, text in cells.items():
        shown = f"[data-cell={key}] summary" if key in ("id", "to") else f"[data-cell={key}]"
        found = found.filter(has=page.locator(shown, has_text=re.compile("^" + re.escape(text) + "$")))
    return found


def unknown_sender_not_credited(t):
    stranger = [r for r in kind(t.records, "deposit_suspense") if r["body"]["reason"] == "unknown_origin"][0]["body"]["identity"]
    amount = f"{int(stranger['amount']) // 1_000_000}.{int(stranger['amount']) % 1_000_000:06d} USDT"
    row = row_with(t.page, "Deposits", kind="Deposit", amount=amount, status=UNKNOWN_STATUS, id=short(stranger["txid"]))
    expect(row).to_have_count(1)
    row.locator("[data-cell=id] summary").click()
    expect(row.locator("[data-cell=id] code")).to_have_text(stranger["txid"])
    row.locator("[data-cell=id] summary").click()


def history_states(t):
    sent = [r["body"] for r in kind(t.records, "withdrawal_completed")]
    btc_tx = [b["txid"] for b in sent if b["block"]["height"] == 870007][0]
    expect(row_with(t.page, "Withdrawals", kind="Withdrawal", amount="0.00020000 BTC", status="Completed",
                    when="block 870007", id=short(btc_tx))).to_have_count(1)
    expect(row_with(t.page, "Withdrawals", kind="Withdrawal", amount="10.000000 USDT", status="Completed")).to_have_count(1)


def ambiguous_words(t):
    failed = [r for r in kind(t.records, "withdrawal_failed")]
    if len(failed) != 1:
        sys.exit(f"the stack's journal holds {len(failed)} withdrawal_failed records, not the one ambiguous failure")
    sent = [r["body"]["txid"] for r in kind(t.records, "withdrawal_sent") if r["body"]["id"] == failed[0]["body"]["id"]]
    row = row_with(t.page, "Withdrawals", kind="Withdrawal", amount="0.00010000 BTC", status=AMBIGUOUS, id=short(sent[0]))
    expect(row).to_have_count(1)


MODE_UNKNOWN = ("This exchange did not say whether it holds real money, so deposits and withdrawals are not shown here. "
                "Reload later.")
MONEY_WORDS = [*NEVER, "REAL MONEY", "Bitcoin mainnet", "USDT on Ethereum", "no value", "owner's list"]


def mode_changed(change):
    def handle(route):
        answer = route.fetch()
        body = answer.json()
        change(body)
        route.fulfill(response=answer, json=body)
    return handle


def unknown_mode_fails_closed(t):
    page = t.page
    changes = {"missing": lambda m: m.pop("mode", None), "empty": lambda m: m.update(mode=""),
               "unknown": lambda m: m.update(mode="mainnet-beta")}
    for label, change in changes.items():
        handle = mode_changed(change)
        page.route("**/v1/markets", handle)
        try:
            page.reload()
            b.heading(page, "Trading")
            b.show(page, "Funds")
            region = funds(page)
            expect(region.get_by_text(MODE_UNKNOWN, exact=True)).to_be_visible()
            expect(page.locator("header #money")).to_be_hidden()
            expect(page.get_by_label("Your deposit address", exact=True)).to_have_count(0)
            expect(page.get_by_role("region", name="Withdraw")).to_have_count(0)
            expect(page.get_by_role("region", name="Deposit")).to_have_count(0)
            expect(page.get_by_role("button", name="Claim faucet")).to_have_count(0)
            for view in views(page):
                b.show(page, view)
                page.wait_for_timeout(300)
                text = body_text(page)
                found = [w for w in MONEY_WORDS if w in text]
                if found:
                    sys.exit(f"with the mode {label}, the {view} view shows {found}")
        finally:
            page.unroute("**/v1/markets", handle)
    page.reload()
    b.heading(page, "Trading")
    b.show(page, "Funds")
    expect(page.locator("header #money")).to_have_text("REAL MONEY")


def sent_to(posts):
    if not posts:
        sys.exit("no withdrawal request was sent")
    return json.loads(posts[-1].post_data)["to"]


def one_precision_per_asset(t):
    page = t.page
    b.show(page, "Funds")
    for label in ("BTC available", "BTC reserved", "BTC held for withdrawals"):
        expect(page.get_by_label(label, exact=True)).to_have_text(BTC_FIXED)
    for label in ("USDT available", "USDT reserved", "Fee reserved"):
        expect(page.get_by_label(label, exact=True)).to_have_text(USDT_FIXED)
    for name in ("Deposits", "Withdrawals"):
        for text in rows(page, name).locator("[data-cell=amount]").all_inner_texts():
            number, asset = text.rsplit(" ", 1)
            if not (BTC_FIXED if asset == "BTC" else USDT_FIXED).match(number):
                sys.exit(f"the {name} row amount {text!r} is not at the asset's one precision")


def no_raw_record_names(t):
    page = t.page
    b.show(page, "Trade")
    recent = page.get_by_role("list", name="Recent activity").get_by_role("listitem")
    expect(recent.first).to_be_visible()
    shown = recent.all_inner_texts()
    recent_texts = list(shown)
    b.show(page, "History")
    page.wait_for_timeout(500)
    shown += page.get_by_role("list", name="History").get_by_role("listitem").all_inner_texts()
    raw = [line for line in shown if RAW_KIND.search(line)]
    if raw:
        sys.exit(f"activity shows raw record names: {raw[:5]}")
    history = page.get_by_role("list", name="History").get_by_role("listitem").all_inner_texts()
    if not any(line.startswith("Balance ") for line in history[:len(recent_texts) + 2]):
        sys.exit(f"the newest history holds no balance record, so Recent activity proves nothing: {history[:6]}")
    balances = [line for line in recent_texts if line.startswith("Balance ")]
    if balances:
        sys.exit(f"Recent activity lists balance records: {balances[:3]}")
    b.show(page, "Funds")


def nothing_overflows_at_390_px(t):
    page = t.page
    page.set_viewport_size(SIZES["phone"])
    try:
        for view in views(page):
            b.show(page, view)
            page.wait_for_timeout(500)
            wide = page.evaluate("[document.scrollingElement.scrollWidth, document.scrollingElement.clientWidth]")
            if wide[0] > wide[1]:
                sys.exit(f"the {view} view is {wide[0]} px wide in a {wide[1]} px window")
    finally:
        page.set_viewport_size(SIZES["desktop"])
        b.show(page, "Funds")


def review(page, to, amount):
    region = withdraw(page)
    done = region.get_by_role("button", name="Done", exact=True)
    if done.count():
        done.click()
    edit = region.get_by_role("button", name="Edit", exact=True)
    if edit.count():
        edit.click()
    region.get_by_label(TO_LABEL, exact=True).fill(to)
    region.get_by_label(AMOUNT_LABEL, exact=True).fill(amount)
    b.write(page, region.get_by_role("button", name="Review", exact=True))


def address_checks(t):
    page = t.page
    for to, said in ((TB1, TESTNET_ADDRESS), (LEGACY_1, LEGACY), ("bc1qnotanaddress", INVALID)):
        review(page, to, "0.0001")
        expect(withdraw(page).get_by_text(said, exact=True)).to_be_visible()


def credit(t):
    address = kind(t.records, "deposit_address")[0]["body"]["address"]
    owner = [r for r in kind(t.records, "owner_wallet_added") if r["body"]["rail"] == RAIL][0]["body"]["address"]
    identity = {"amount": "20000", "k": 0, "network": "bitcoin", "to": address, "token": None, "txid": "5a" * 32}
    s, a = t.driver.fenced("/internal/v1/credit", {"rail": RAIL, "identity": identity, "block": cd.block("5b", 870100),
                                                    "origin": [owner]})
    if s != 200:
        sys.exit(f"the mainnet credit answered {s}: {a}")
    print(f"NOTE: the mainnet credit answered {a}", flush=True)
    expect(t.page.get_by_label("BTC available")).to_have_text("0.00020000", timeout=SEAL_WAIT_MS)
    return owner


def new_address_step_and_fee(t):
    page = t.page
    review(page, FRESH_BC1, "0.0001")
    region = withdraw(page)
    expect(region.get_by_text(f"Send 0.00010000 BTC on Bitcoin mainnet to {FRESH_BC1}? {FEE} This cannot be undone once it is sent.",
                              exact=True)).to_be_visible()
    send = region.get_by_role("button", name="Send withdrawal", exact=True)
    region.get_by_label(TICK, exact=True).check()
    expect(send).to_be_disabled()
    last4 = region.get_by_label(NEW_ADDRESS, exact=True)
    last4.fill("xxxx")
    expect(send).to_be_disabled()
    posts = []
    page.on("request", lambda r: posts.append(r) if r.method == "POST" and r.url.endswith("/v1/withdrawals") else None)
    send.click(force=True)
    send.dblclick(force=True)
    last4.press("Enter")
    page.wait_for_timeout(1000)
    if posts:
        sys.exit(f"a disabled Send, a double click or Enter sent {len(posts)} withdrawal requests")
    last4.fill(FRESH_BC1[-4:])
    expect(send).to_be_enabled()
    b.write(page, send)
    expect(region.get_by_text(OFF_LIST, exact=True)).to_be_visible()
    if sent_to(posts) != FRESH_BC1:
        sys.exit(f"the request after the last-4 confirmation went to {sent_to(posts)!r}, not the reviewed {FRESH_BC1!r}")


def known_address_sends(t):
    page = t.page
    owner = [r for r in kind(t.records, "owner_wallet_added") if r["body"]["rail"] == RAIL][0]["body"]["address"]
    review(page, owner, "0.0001")
    region = withdraw(page)
    expect(region.get_by_text(f"Send 0.00010000 BTC on Bitcoin mainnet to {owner}? {FEE} This cannot be undone once it is sent.",
                              exact=True)).to_be_visible()
    expect(region.get_by_label(NEW_ADDRESS, exact=True)).to_have_count(0)
    region.get_by_label(TICK, exact=True).check()
    with page.expect_request(lambda r: r.method == "POST" and r.url.endswith("/v1/withdrawals")) as sent:
        b.write(page, region.get_by_role("button", name="Send withdrawal", exact=True))
    if sent_to([sent.value]) != owner:
        sys.exit(f"the request went to {sent_to([sent.value])!r}, not the reviewed {owner!r}")
    newest = rows(page, "Withdrawals").first
    expect(cell(newest, "status")).to_have_text("Requested: waiting to be sent")
    expect(newest.locator("[data-cell=id]")).to_have_text("No transaction yet")
    expect(cell(newest, "amount")).to_have_text("0.00010000 BTC")
    expect(cell(newest, "status")).to_have_text("Requested: waiting to be sent")
    expect(cell(newest, "to")).to_have_text(short(owner))
    expect(newest.get_by_role("button", name="Cancel", exact=True)).to_be_visible()
    btc_rows = rows(page, "Deposits").filter(has=page.locator("[data-cell=amount]", has_text=re.compile(r" BTC$")))
    expect(cell(btc_rows.first, "amount")).to_have_text("0.00020000 BTC")
    limits_say(page, t.records, extra=10_000)


def paused_rail(t):
    s, a = t.driver.fenced("/internal/v1/rail_pause", {"rail": RAIL, "cause": "node"})
    if s != 200:
        sys.exit(f"the rail pause answered {s}: {a}")
    region = funds(t.page)
    expect(region.get_by_text(PAUSED, exact=True)).to_be_visible()
    expect(region.locator("#deposit-address")).to_be_hidden()
    expect(region.get_by_text(REAL_DEPOSIT, exact=True)).to_be_hidden()
    expect(region.get_by_label(TO_LABEL, exact=True)).to_be_hidden()
    expect(region.get_by_role("button", name="Review", exact=True)).to_be_hidden()


def screenshots(t):
    page = t.page
    for size, viewport in SIZES.items():
        page.set_viewport_size(viewport)
        for scheme in ("light", "dark"):
            page.emulate_media(color_scheme=scheme)
            for view in [v for v in ("Funds", "Trade", "Account") if v in views(page)]:
                b.show(page, view)
                page.wait_for_timeout(500)
                no_test_words(page, f"the {view} view, {size}, {scheme}")
                page.screenshot(path=str(SHOTS / f"mainnet-{view.lower()}-{size}-{scheme}.png"), full_page=True)
    page.set_viewport_size(SIZES["desktop"])
    page.emulate_media(color_scheme="light")
    b.show(page, "Funds")


def seated(page):
    who = page.request.get("/auth/sessions/whoami")
    if who.status != 200:
        sys.exit(f"whoami answered {who.status}")
    identity = who.json()["identity"]["id"]
    print(f"SEAT {identity}", flush=True)
    answer = sys.stdin.readline().strip()
    if answer != "SEATED":
        sys.exit(f"the harness did not seat the page's account as a001: {answer}")
    page.reload()
    b.heading(page, "Trading")
    got = b.session(page)["account"]
    if got != SEAT:
        sys.exit(f"the page's account is {got}, not the mainnet seat {SEAT}")


def sign_up_words(page):
    page.goto("/")
    b.heading(page, "Sign in")
    expect(page.locator("header #money")).to_have_text("REAL MONEY")
    b.heading(page, "Everyone in a batch gets one price")
    facts = page.get_by_role("list", name="Good to know", exact=True).get_by_role("listitem")
    expect(facts).to_have_count(1)
    expect(facts).to_contain_text("API documentation")
    no_test_words(page, "the sign-in screen")
    expect(page.locator("#front-challenge")).to_be_hidden()
    page.goto("/challenge/")
    expect(page.get_by_role("status")).to_have_text("There is no challenge on this exchange.")
    expect(page.locator("#challenge-page")).to_be_hidden()
    expect(page.locator("[data-challenge-link]").first).to_be_hidden()
    page.goto("/")
    b.heading(page, "Sign in")
    page.get_by_role("button", name="Create an account").click()
    b.heading(page, "Sign up")
    note = page.get_by_role("note", name="Before you sign up")
    expect(note.get_by_text("If you ask for a fresh account instead, the old account and its balances are lost.", exact=True)).to_be_visible()
    no_test_words(page, "the sign-up screen")


CHECKS = [
    ("real_money_label_and_no_faucet_in_mainnet_mode", label_and_no_faucet),
    ("the_outside_price_shows_and_the_operator_note_does_not_in_mainnet_mode", outside_price_and_no_operator_note),
    ("no_test_money_testnet_or_faucet_words_on_any_view", no_test_wording_on_any_view),
    ("funds_names_each_rail_in_words_and_says_usdt_is_not_open", funds_rails_in_words),
    ("the_deposit_address_shows_with_6_confirmations", deposit_address_and_finality),
    ("the_limit_line_says_what_is_left_today_and_the_fee", limits_today),
    ("a_deposit_from_an_unknown_sender_reads_received_not_credited", unknown_sender_not_credited),
    ("past_withdrawals_read_completed_in_words", history_states),
    ("an_ambiguous_withdrawal_reads_under_review", ambiguous_words),
    ("a_testnet_legacy_or_mistyped_address_sends_nothing", address_checks),
    ("a_new_address_needs_its_last_4_characters_and_the_fee_shows_first", new_address_step_and_fee),
    ("a_known_owner_address_sends_and_the_limit_line_counts_it", known_address_sends),
    ("each_asset_shows_one_precision_in_balances_and_funds_rows", one_precision_per_asset),
    ("recent_activity_and_history_show_no_raw_record_names", no_raw_record_names),
    ("no_view_overflows_sideways_at_390_px", nothing_overflows_at_390_px),
    ("a_paused_rail_shows_only_its_pause_line", paused_rail),
    ("an_unknown_mode_shows_no_money_words_no_faucet_and_no_funds_forms", unknown_mode_fails_closed),
    ("screenshots_show_no_test_words_in_either_theme_or_size", screenshots),
]


def main():
    b.ready()
    stop = threading.Event()
    threading.Thread(target=post_checkpoints, args=(stop,), daemon=True).start()
    failed = []
    with sync_playwright() as p:
        browser = p.chromium.launch()
        run = b.Run(browser, None)
        ctx, page = run.context(viewport=SIZES["desktop"])
        ctx.grant_permissions(["clipboard-read", "clipboard-write"], origin=b.BASE)
        sign_up_words(page)
        b.enrolled_account(page)
        seated(page)
        b.show(page, "Funds")
        records = journal()
        t = types.SimpleNamespace(page=page, failed=failed, records=records, driver=cd.Driver(cd.CUSTODY_PORT, FUNDS, HOST))
        credited = False
        for name, fn in CHECKS:
            if fn in (new_address_step_and_fee, known_address_sends) and not credited:
                try:
                    credit(t)
                    credited = True
                except (SystemExit, AssertionError) as e:
                    failed.append("a_mainnet_credit_from_an_owner_wallet_raises_btc_available")
                    print(f"FAIL: a_mainnet_credit_from_an_owner_wallet_raises_btc_available: {e}", flush=True)
                    continue
            check(t, name, fn)
        ctx.close()
        browser.close()
    stop.set()
    if failed:
        b.fail(f"{len(failed)} mainnet page checks failed: {failed}")
    b.passed(f"all {len(CHECKS)} mainnet page checks")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        b.fail(f"{type(e).__name__}: {e}")
