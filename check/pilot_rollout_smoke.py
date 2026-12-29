import decimal
import os
import secrets
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import kratos_flows as k
import pilot_smoke as ps


def say(*a):
    print(f"[{time.strftime('%H:%M:%S', time.gmtime())}Z]", *a, flush=True)


def need(ok, what):
    say(("PASS " if ok else "FAIL ") + what)
    if not ok:
        raise RuntimeError(what)


PAUSES = {"sign-up": ("signup_paused", "email_paused"), "verification": ("email_paused",), "signed-out feedback": ("feedback_paused",)}


class NotExercised(Exception):
    pass


def paused(mode, part, status, answer):
    code = answer.get("code") if status == 429 and isinstance(answer, dict) else None
    if code not in PAUSES[part] or (mode != "open" and part != "signed-out feedback"):
        return False
    say(f"NOT EXERCISED {part}: 429 {code}")
    return True


def limited(status, answer):
    code = answer.get("code") if isinstance(answer, dict) else None
    if not isinstance(code, str):
        return None
    if code.startswith("faucet_") or (status == 429 and code.endswith("_paused")):
        return code
    return None


def ticks_of(text):
    if not isinstance(text, str):
        return None
    try:
        value = decimal.Decimal(text)
    except decimal.InvalidOperation:
        return None
    if not value.is_finite() or value <= 0:
        return None
    scaled = value * 100
    if scaled != scaled.to_integral_value():
        return None
    return int(scaled)


def mode_of(argv):
    if not 1 <= len(argv) <= 2 or not argv[0].startswith("https://") or (len(argv) == 2 and argv[1] not in ("invited", "open")):
        sys.exit("usage: pilot_rollout_smoke.py <https origin> [invited|open]")
    return argv[1] if len(argv) == 2 else "invited"


def invite_commands(mode, run):
    return [] if mode == "open" else [f"sudo -n /opt/fbx/deploy/pilot-smoke-invite.sh add {run}"]


def join(pilot, origin, address, password, since, mode):
    c = k.Client(pilot.auth)
    status, answer = k.submit(c, "registration", k.start(c, "registration"), {"method": "password", "traits": {"email": address}, "password": password})
    if paused(mode, "sign-up", status, answer):
        raise NotExercised
    need(status == 200, f"the {'uninvited' if mode == 'open' else 'invited'} smoke address registers ({status})")
    key, _, code = pilot.code(address, since)
    need(code is not None, "the verification mail arrives")
    flow = k.start(c, "verification")
    status, answer = k.submit(c, "verification", flow, {"method": "code", "email": address})
    if paused(mode, "verification", status, answer):
        raise NotExercised
    _, _, code = pilot.code(address, since, seen={key})
    status, answer = k.submit(c, "verification", answer, {"method": "code", "code": code}) if code else (0, {})
    need(status == 200 and answer.get("state") == "passed_challenge", f"the address verifies with the SES code ({status})")
    c = k.Client(pilot.auth)
    k.submit(c, "login", k.start(c, "login"), {"method": "password", "identifier": address, "password": password})
    flow = k.start(c, "settings")
    secret = next((n["attributes"]["text"]["text"] for n in flow["ui"]["nodes"] if n["attributes"].get("id") == "totp_secret_key"), None)
    need(secret is not None, "the settings flow offers TOTP")
    step = k.step_after(0)
    k.submit(c, "settings", flow, {"method": "totp", "totp_code": k.totp(secret, step)})
    signed, status, who = ps.sign_in(pilot.auth, address, password, secret, step)
    need(status == 200 and who.get("authenticator_assurance_level") == "aal2", f"password and TOTP reach aal2 ({status})")
    status, session = ps.session_write(signed, origin, "GET", "/v1/session")
    need(status == 200 and bool(session.get("account")), f"the session opens an account ({status})")
    return signed


def claim_faucet(origin, users):
    for signed in users.values():
        status, answer = ps.session_write(signed, origin, "POST", "/v1/faucet")
        code = limited(status, answer)
        if code:
            say(f"NOT EXERCISED faucet: {status} {code}")
            raise NotExercised
        need(status == 200 and isinstance(answer, dict) and answer.get("reply") == "done", f"the faucet claim is done ({status})")


def place(origin, signed, side, price):
    status, answer = ps.session_write(signed, origin, "POST", "/v1/orders",
                                      {"client_id": 1, "side": side, "price": price, "lots": 1, "tif": "gtc"})
    code = limited(status, answer)
    if code:
        say(f"NOT EXERCISED orders: {status} {code}")
        raise NotExercised
    need(status == 200 and isinstance(answer, dict) and answer.get("reply") == "accepted" and type(answer.get("order")) is int,
         f"the {side} order is accepted ({status})")
    return answer["order"]


def filled(origin, signed, order):
    v1 = k.Client(origin, signed.jar)
    status, session = v1.ready("GET", "/v1/session")
    opened = session.get("opened", {}) if status == 200 and isinstance(session, dict) else {}
    status, history = v1.ready("GET", f"/v1/history?from_gen={opened.get('gen')}&from_seq={opened.get('seq')}")
    entries = history.get("entries", []) if status == 200 and isinstance(history, dict) else []
    return any(isinstance(e, dict) and e.get("kind") == "fill" and isinstance(e.get("body"), dict) and e["body"].get("order") == order
               for e in entries)


def trade(origin, users, seller, buyer):
    status, market = k.Client(origin).ready("GET", "/v1/markets")
    need(status == 200 and isinstance(market, dict), f"/v1/markets answers ({status})")
    reference = market.get("reference")
    accepted = market.get("accepted")
    price = ticks_of(reference.get("price") if isinstance(reference, dict) else None)
    sell_min = ticks_of(accepted.get("sell_min") if isinstance(accepted, dict) else None)
    buy_max = ticks_of(accepted.get("buy_max") if isinstance(accepted, dict) else None)
    need(price is not None and sell_min is not None and buy_max is not None and sell_min <= price <= buy_max,
         "the reference price is inside the accepted band")
    orders = {seller: place(origin, users[seller], "sell", price), buyer: place(origin, users[buyer], "buy", price)}
    deadline, seen = time.monotonic() + ps.FILL_WAIT_S, set()
    while time.monotonic() < deadline and seen != set(orders):
        for address, order in orders.items():
            if address not in seen and filled(origin, users[address], order):
                seen.add(address)
        if seen != set(orders):
            time.sleep(2)
    need(seen == set(orders), f"both accounts read their fills ({len(seen)} of {len(orders)})")
    for address in (seller, buyer):
        status, answer = ps.session_write(users[address], origin, "DELETE", "/v1/orders")
        need(status == 200 and isinstance(answer, dict) and isinstance(answer.get("cancelled"), list) and isinstance(answer.get("queued"), list),
             f"the account cancels what is left ({status})")


def main():
    mode = mode_of(sys.argv[1:])
    origin = sys.argv[1].rstrip("/")
    config = Path(os.environ.get("FBX_PILOT_CONFIG", Path.home() / ".config" / "fbx"))
    pilot = ps.Pilot(origin, config)
    run = ps.run_id()
    first, second = ps.addresses(run)
    since = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime())
    rc = 1
    try:
        for command in invite_commands(mode, run):
            pilot.ssh(command)
        status, answer = k.Client(origin).call("POST", "/v1/feedback", {"message": f"rollout smoke {run}", "may_reply": False, "view": "sign-in"})
        if not paused(mode, "signed-out feedback", status, answer):
            need(status == 200 and answer == {"received": True}, f"feedback sent signed out is received ({status})")
        users = {address: join(pilot, origin, address, secrets.token_urlsafe(18), since, mode) for address in (first, second)}
        status, answer = ps.session_write(users[first], origin, "POST", "/v1/feedback", {"message": f"rollout smoke {run} signed in", "may_reply": False, "view": "account"})
        need(status == 200 and answer == {"received": True}, f"feedback sent signed in is received ({status})")
        claim_faucet(origin, users)
        trade(origin, users, first, second)
        rc = 0
    except NotExercised:
        rc = 0
    except (RuntimeError, OSError, KeyError, TypeError) as e:
        say("FAIL", repr(e)[:300])
    finally:
        r = pilot.ssh(f"sudo -n /opt/fbx/deploy/pilot-smoke-cleanup.sh {run}", check=False)
        counted = pilot.ssh(f"sudo -n /opt/fbx/deploy/pilot-smoke-cleanup.sh --count {run}", check=False).stdout.split()
        gone = r.returncode == 0 and len(counted) > 3 and counted[0] == "0" and counted[3] == "0"
        say(("PASS" if gone else "FAIL"), "the run leaves no smoke identity and no smoke invite")
        if not gone:
            rc = 1
    say("RESULT", "PASS" if rc == 0 else "FAIL")
    sys.exit(rc)


if __name__ == "__main__":
    main()
