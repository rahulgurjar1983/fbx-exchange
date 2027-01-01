import fcntl
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fbx_request
sys.path.insert(0, str(Path(__file__).resolve().parent / "page_e2e"))
import clients
import kratos_flows as k
import page_e2e

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
MARKER_LOCK = "/dev/shm/fbx-volume-marker.lock"
FILES = ["-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(ROOT / "deploy" / "compose.identity.yaml"),
         "-f", str(ROOT / "deploy" / "compose.invites.yaml"), "-f", str(ROOT / "check" / "smoke.compose.yaml"),
         "-f", str(ROOT / "check" / "page_e2e.compose.yaml")]
ORIGIN = "http://127.0.0.1:8080"
RESTING_PRICE = 9_500_000
MAIL_WAIT_S = 60
JOIN_WINDOW_S = 61
READY_WAIT_S = 120
results = []


def check(number, name, problems):
    results.append((number, name, problems))
    print(f"{'FAIL' if problems else 'PASS'} {number} {name}{': ' + '; '.join(problems) if problems else ''}", flush=True)


def docker(*args, check=False, timeout=300):
    return subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=check)


class Stack:
    def __init__(self, project, env, invites):
        self.project, self.env, self.invites = project, env, invites

    def compose(self, *args, timeout=600):
        return subprocess.run(["docker", "compose", "-p", self.project, *FILES, *args], env=self.env, capture_output=True,
                              text=True, timeout=timeout, check=False)

    def up(self):
        r = self.compose("up", "-d", "--wait", "--quiet-pull", "--build", "front", "mailpit", timeout=2400)
        if r.returncode != 0:
            logs = self.compose("logs", "--no-color", "--tail", "60").stdout
            k.fail(f"the stack did not come up: {r.stderr[-2000:]}\n{logs[-3000:]}")
        exchange = self.port("exchange", 8081)
        self.base = f"http://127.0.0.1:{exchange}"
        self.auth = self.base + "/auth"
        self.mailpit = f"http://127.0.0.1:{self.port('mailpit', 8025)}"
        deadline = time.monotonic() + READY_WAIT_S
        while time.monotonic() < deadline:
            try:
                status, answer = k.Client(self.auth).call("GET", "/sessions/whoami")
                if status == 401:
                    return
            except OSError:
                pass
            time.sleep(1)
        k.fail(f"Kratos, through the exchange's /auth/ proxy, did not answer in {READY_WAIT_S} s")

    def port(self, service, inner):
        out = self.compose("port", service, str(inner)).stdout.strip()
        m = re.fullmatch(r"127\.0\.0\.1:(\d+)", out)
        if not m:
            k.fail(f"{service}:{inner} is not published on 127.0.0.1: {out!r}")
        return int(m.group(1))

    def script(self, name, *args):
        env = {**os.environ, "FBX_PROJECT": self.project, "FBX_INVITES_DIR": str(self.invites.parent), "FBX_API_URL": self.base}
        return subprocess.run(["bash", str(AWS / name), *args], env=env, capture_output=True, text=True, timeout=300, check=False)

    def account_of(self, identity):
        r = self.compose("exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", "identity", "-tA", "-v", "ON_ERROR_STOP=1",
                         "-c", f"SELECT encode(account, 'hex') FROM account WHERE identity = '{identity}'")
        return r.stdout.strip() or None

    def observe(self, account, keys):
        r = self.compose("exec", "-T", "exchange", "fbx-exchange", "key", "create", "--account", account, "--scope", "read")
        if r.returncode != 0:
            return None, None
        path = keys / f"{account}-{secrets.token_hex(4)}.json"
        page_e2e.private(path, r.stdout.strip())
        _, orders = signed_ready(self.base, str(path), "GET", "/v1/orders/open")
        _, balance = signed_ready(self.base, str(path), "GET", "/v1/balance")
        return orders.get("orders") if isinstance(orders, dict) else None, balance


def code_for(stack, address, seen):
    deadline = time.monotonic() + MAIL_WAIT_S
    while time.monotonic() < deadline:
        for m in k.mails(stack.mailpit, address):
            if m["ID"] not in seen:
                hit = re.search(r"\b(\d{6})\b", m.get("Text", ""))
                if hit:
                    return m["ID"], hit.group(1)
        time.sleep(1)
    return None, None


def join(c, address, password):
    for _ in range(3):
        status, answer = k.submit(c, "registration", k.start(c, "registration"),
                                  {"method": "password", "traits": {"email": address}, "password": password})
        if status != 429:
            return status, answer
        time.sleep(JOIN_WINDOW_S)
    return status, answer


def register(stack, address, password):
    k.invite(stack.invites, address)
    seen = {m["ID"] for m in k.mails(stack.mailpit, address)}
    c = k.Client(stack.auth)
    status, answer = join(c, address, password)
    later = [w["flow"]["id"] for w in (answer.get("continue_with") or []) if w.get("action") == "show_verification_ui"] \
        if status == 200 and isinstance(answer, dict) else []
    if len(later) != 1:
        return None
    _, code = code_for(stack, address, seen)
    if code is None:
        return None
    _, flow = c.call("GET", f"/self-service/verification/flows?id={later[0]}")
    status, answer = k.submit(c, "verification", flow, {"method": "code", "code": code})
    return c if status == 200 and answer.get("state") == "passed_challenge" else None


def password_login(stack, address, password):
    c = k.Client(stack.auth)
    status, answer = k.submit(c, "login", k.start(c, "login"), {"method": "password", "identifier": address, "password": password})
    return c, status, answer


def enrol(c, after):
    status, flow = c.call("GET", "/self-service/settings/browser")
    if status != 200:
        return None, f"the settings flow answered {status}: {str(flow)[:200]}"
    secret = next((n["attributes"]["text"]["text"] for n in flow["ui"]["nodes"] if n["attributes"].get("id") == "totp_secret_key"), None)
    if secret is None:
        return None, "the settings flow offers no TOTP secret"
    step = k.step_after(after)
    status, answer = k.submit(c, "settings", flow, {"method": "totp", "totp_code": k.totp(secret, step)})
    if status != 200 or answer.get("state") != "success":
        return None, f"adding TOTP answered {status}: {str(answer)[:200]}"
    return secret, step


def second_factor(c, secret, after):
    status, answer = c.call("GET", "/sessions/whoami")
    if status == 403 and isinstance(answer, dict) and answer.get("flow"):
        _, flow = c.call("GET", f"/self-service/login/flows?id={answer['flow']}")
        step = k.step_after(after)
        k.submit(c, "login", flow, {"method": "totp", "totp_code": k.totp(secret, step)})
        status, answer = c.call("GET", "/sessions/whoami")
        return status, answer, step
    return status, answer, after


def signed_ready(base, key_file, method, target):
    text = (Path(__file__).resolve().parent.parent / "crates" / "fbx-budget" / "src" / "lib.rs").read_text()
    tries, wait = clients.tries(text), clients.budget_seconds(text, "RETRY_AFTER")
    key_id, secret = fbx_request.read_key(key_file)

    def once():
        status, markets, _ = clients.until_answered(lambda: (*fbx_request.call(base, "GET", "/v1/markets"), {}), tries, wait)
        if status != 200:
            return status, markets, {}
        now_us = time.time_ns() // 1000
        timestamp = now_us // 1000
        signature = fbx_request.sign(secret, markets["generation"], timestamp, now_us, method, target, b"")
        headers = {"fbx-key": key_id, "fbx-generation": markets["generation"], "fbx-timestamp": str(timestamp),
                   "fbx-nonce": str(now_us), "fbx-signature": signature}
        return (*fbx_request.call(base, method, target, b"", headers), {})

    status, answer, _ = clients.until_answered(once, tries, wait)
    return status, answer


def v1(stack, c, method, path, body=None):
    client = k.Client(stack.base, c.jar)
    status, session = client.ready("GET", "/v1/session")
    if method == "GET" or status != 200:
        return (status, session) if path == "/v1/session" else client.ready("GET", path)
    return client.ready(method, path, body, extra={"Origin": ORIGIN, "X-CSRF-Token": session["csrf"]})


def enrolled_user(stack, label):
    address = f"{label}-{secrets.token_hex(4)}@example.test"
    password = secrets.token_urlsafe(18)
    c = register(stack, address, password)
    if c is None:
        return None, f"{label} could not register and verify"
    c, status, answer = password_login(stack, address, password)
    if status != 200:
        return None, f"{label} could not sign in: {status}"
    secret, step = enrol(c, 0)
    if secret is None:
        return None, f"{label} could not enrol TOTP: {step}"
    status, who = c.call("GET", "/sessions/whoami")
    if status != 200 or who.get("authenticator_assurance_level") != "aal2":
        return None, f"{label} did not reach aal2 after enrolling"
    return {"address": address, "password": password, "client": c, "secret": secret, "step": step,
            "identity": who["identity"]["id"]}, None


def funded_user(stack, label, rest_order):
    user, error = enrolled_user(stack, label)
    if error:
        return None, error
    c = user["client"]
    status, session = v1(stack, c, "GET", "/v1/session")
    if status != 200:
        return None, f"{label}'s session opened no account: {status}"
    status, answer = v1(stack, c, "POST", "/v1/faucet")
    if status != 200:
        return None, f"{label}'s faucet claim answered {status}"
    if rest_order:
        status, answer = v1(stack, c, "POST", "/v1/orders", {"client_id": 1, "side": "buy", "price": RESTING_PRICE, "lots": 1, "tif": "gtc"})
        if status != 200 or answer.get("reply") != "accepted":
            return None, f"{label}'s resting buy answered {status}: {answer}"
    return {**user, "account": session["account"]}, None


def settle(stack, account, keys, want_orders):
    deadline = time.monotonic() + MAIL_WAIT_S
    while time.monotonic() < deadline:
        orders, balance = stack.observe(account, keys)
        if orders is not None and len(orders) == want_orders:
            return orders, balance
        time.sleep(1)
    return stack.observe(account, keys)


def abandon(stack, keys):
    problems = []
    user, error = funded_user(stack, "abandon", True)
    if error:
        check("L.1", "abandon_cancels_open_orders_and_the_new_identity_gets_a_new_account", [error])
        return
    settle(stack, user["account"], keys, 1)
    r = stack.script("pilot-reset-identity.sh", "abandon", user["address"])
    if r.returncode == 0:
        orders, _ = stack.observe(user["account"], keys)
        problems.append(f"the old account has {len(orders or [])} open order" + ("s" if len(orders or []) != 1 else ""))
    elif user["client"].call("GET", "/sessions/whoami")[0] != 200:
        problems.append("a refused abandon still removed the identity")
    status, _ = v1(stack, user["client"], "DELETE", "/v1/orders")
    if status != 200:
        problems.append(f"the tester's DELETE /v1/orders answered {status}")
    orders, balance = settle(stack, user["account"], keys, 0)
    r = stack.script("pilot-reset-identity.sh", "abandon", user["address"])
    if r.returncode != 0:
        problems.append(f"abandon after the cancel exited {r.returncode}: {r.stderr[-300:]}")
    orders, balance = stack.observe(user["account"], keys)
    if orders is None or orders:
        problems.append(f"the old account has {len(orders or [])} open orders after abandon")
    if not isinstance(balance, dict) or balance.get("usdt_available") != "10000000000":
        problems.append(f"the old account's balance is {balance}, not the faucet's 10,000 USDT")
    if user["client"].call("GET", "/sessions/whoami")[0] == 200:
        problems.append("the abandoned identity's session still answers")
    c = register(stack, user["address"], user["password"])
    if c is None:
        problems.append("the abandoned address could not register again")
    else:
        c, status, _ = password_login(stack, user["address"], user["password"])
        secret, step = enrol(c, 0)
        status, session = v1(stack, c, "GET", "/v1/session")
        if secret is None:
            problems.append(f"the new identity could not enrol TOTP: {step}")
        elif status != 200 or session.get("account") == user["account"]:
            problems.append(f"the new identity's account is {session.get('account') if isinstance(session, dict) else status}, not a new one")
    check("L.1", "abandon_cancels_open_orders_and_the_new_identity_gets_a_new_account", problems)


def same_account(stack, keys, user, c, problems, label):
    status, session = v1(stack, c, "GET", "/v1/session")
    if status != 200 or session.get("account") != user["account"]:
        problems.append(f"after the {label} reset the session's account is {session.get('account') if isinstance(session, dict) else status}, not {user['account']}")
    orders, balance = stack.observe(user["account"], keys)
    if orders is None or len(orders) != 1 or orders[0].get("price") != RESTING_PRICE:
        problems.append(f"after the {label} reset the account's open orders are {orders}")
    if not isinstance(balance, dict) or balance.get("btc_available") != "10000000":
        problems.append(f"after the {label} reset the account's balance is {balance}")


def totp_reset_unfunded(stack, keys):
    problems = []
    name = "lost_totp_reset_before_the_account_opens_keeps_the_identity"
    user, error = enrolled_user(stack, "totpnew")
    if error:
        check("L.2a", name, [error])
        return
    if stack.account_of(user["identity"]) is not None:
        check("L.2a", name, ["the identity holds an account before its first session"])
        return
    r = stack.script("pilot-reset-identity.sh", "totp", user["address"])
    if r.returncode != 0:
        problems.append(f"the totp reset exited {r.returncode}: {r.stderr[-300:]}")
    elif "holds no exchange account" not in r.stdout:
        problems.append("the reset did not say the identity holds no account")
    c, status, answer = password_login(stack, user["address"], user["password"])
    who_status, who = c.call("GET", "/sessions/whoami")
    if who_status != 200:
        problems.append("aal2 not reached: a password sign-in after the reset gives whoami " + str(who_status))
    else:
        secret, step = enrol(c, user["step"])
        if secret is None or secret == user["secret"]:
            problems.append(f"aal2 not reached: no new TOTP secret could be enrolled: {step}")
        else:
            c, status, _ = password_login(stack, user["address"], user["password"])
            status, who, _ = second_factor(c, secret, step)
            if status != 200 or who.get("authenticator_assurance_level") != "aal2":
                problems.append(f"aal2 not reached with the password and the new TOTP: {status}")
            elif who["identity"]["id"] != user["identity"]:
                problems.append("the identity id changed")
            else:
                status, session = v1(stack, c, "GET", "/v1/session")
                account = session.get("account") if isinstance(session, dict) else None
                if status != 200 or not account:
                    problems.append(f"the first session after the reset opened no account: {status}")
                elif stack.account_of(user["identity"]) != account:
                    problems.append("the key store does not hold the session's account for the identity")
    check("L.2a", name, problems)


def totp_reset_funded(stack, keys):
    problems = []
    name = "lost_totp_reset_on_a_funded_account_is_refused_and_points_to_abandon"
    user, error = funded_user(stack, "totp", True)
    if error:
        check("L.2b", name, [error])
        return
    settle(stack, user["account"], keys, 1)
    r = stack.script("pilot-reset-identity.sh", "totp", user["address"])
    if r.returncode == 0:
        problems.append("the totp reset of a funded account exited 0")
    elif user["account"] not in r.stderr or f"pilot-reset-identity.sh abandon {user['address']}" not in r.stderr:
        problems.append(f"the refusal does not name the account and the abandon path: {r.stderr[-300:]}")
    c, status, _ = password_login(stack, user["address"], user["password"])
    status, who, _ = second_factor(c, user["secret"], user["step"])
    if status != 200 or who.get("authenticator_assurance_level") != "aal2" or who["identity"]["id"] != user["identity"]:
        problems.append(f"the old TOTP device no longer reaches aal2 on the same identity: {status} "
                        f"{who.get('authenticator_assurance_level') if isinstance(who, dict) else ''}")
    else:
        same_account(stack, keys, user, c, problems, "refused totp")
    check("L.2b", name, problems)


def password_reset(stack, keys):
    problems = []
    user, error = funded_user(stack, "password", True)
    signed_out = "an_operator_password_reset_signs_out_the_sessions_open_before_it"
    if error:
        check("L.3", "lost_password_reset_keeps_the_same_account_and_balance", [error])
        check("L.3b", signed_out, [error])
        return
    before = user["client"].call("GET", "/sessions/whoami")[0]
    r = stack.script("pilot-reset-identity.sh", "password", user["address"])
    after = (user["client"].call("GET", "/sessions/whoami")[0], v1(stack, user["client"], "GET", "/v1/session")[0])
    if before != 200:
        check("L.3b", signed_out, [f"the session before the reset answered whoami {before}, so nothing is proved"])
    elif r.returncode != 0:
        check("L.3b", signed_out, [f"the password reset exited {r.returncode}: {r.stderr[-300:]}"])
    else:
        check("L.3b", signed_out, [] if after == (401, 401) else [f"a session open before the reset answers whoami {after[0]} and /v1/session {after[1]} after it, not 401"])
    told = re.search(r"^one-time password for \S+: (\S+)$", r.stdout, re.MULTILINE)
    if r.returncode != 0 or told is None:
        problems.append(f"sign-in refused: the password reset exited {r.returncode} and gave no one-time password")
    else:
        _, status, _ = password_login(stack, user["address"], user["password"])
        if status != 400:
            problems.append(f"the old password answered {status}, not 400")
        c, status, _ = password_login(stack, user["address"], told.group(1))
        if status not in (200, 422):
            problems.append(f"sign-in refused with the one-time password: {status}")
        else:
            status, who, _ = second_factor(c, user["secret"], user["step"])
            if status != 200 or who.get("authenticator_assurance_level") != "aal2" or who["identity"]["id"] != user["identity"]:
                problems.append(f"the kept TOTP device did not reach aal2 on the same identity: {status}")
            same_account(stack, keys, user, c, problems, "password")
    check("L.3", "lost_password_reset_keeps_the_same_account_and_balance", problems)


def safe_tail(text, secrets_seen):
    for value in secrets_seen:
        text = text.replace(value, "[redacted]")
    lines = [line for line in text.splitlines() if line.strip()]
    return lines[-1][:300] if lines else "no stderr"


def house_resume(stack):
    name = "house-partial"
    result = "house_resume_verifies_an_unverified_operator_and_opens_the_account"
    address = f"operator-{name}-1@" + "pilot.fbatchex.com"
    previous = secrets.token_urlsafe(24)
    k.invite(stack.invites, address)
    status, answer = join(k.Client(stack.auth), address, previous)
    if status != 200:
        check("L.6", result, [f"registration answered {status}"])
        return
    identity = answer["identity"]
    if not any(a["value"] == address and a["verified"] is False for a in identity["verifiable_addresses"]):
        check("L.6", result, ["registration did not leave the operator address unverified"])
        return
    if stack.account_of(identity["id"]) is not None:
        check("L.6", result, ["the identity already has an exchange account"])
        return
    env = {**os.environ, "FBX_PROJECT": stack.project, "FBX_INVITES_DIR": str(stack.invites.parent),
           "FBX_API_URL": stack.base, "FBX_DEPLOY_DIR": str(AWS)}
    r = subprocess.run(["bash", "-s", "--", "house-create", name, "yes"], input=(AWS / "pilot-ops.sh").read_text(),
                       env=env, capture_output=True, text=True, timeout=300, check=False)
    problems = []
    if r.returncode != 0:
        detail = "Kratos did not verify the operator address" if "Kratos did not verify the operator address" in r.stderr else f"house-create exited {r.returncode}: {safe_tail(r.stderr, [address, previous])}"
        problems.append(detail)
    else:
        saved = json.loads(r.stdout)
        if (saved["email"] != address or not saved["password"] or saved["password"] == previous or not saved["totp"]
                or saved["account"] != stack.account_of(identity["id"])):
            problems.append("house-create did not reset the password, enrol TOTP and open an account on the original identity")
        if any(value in r.stderr for value in (address, previous, saved["password"], saved["totp"])):
            problems.append("house-create reported credentials on stderr")
    check("L.6", result, problems)


def smoke_cleanup(stack):
    problems = []
    run, other = f"{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}", f"20261123t000000z-{secrets.token_hex(4)}"
    tester = f"alice-{secrets.token_hex(4)}@example.test"
    made = [tester, f"smoke-{run}-a@pilot.fbatchex.com", f"smoke-{run}-b@pilot.fbatchex.com", f"smoke-{other}-a@pilot.fbatchex.com"]
    for address in made:
        k.invite(stack.invites, address)
        status, _ = join(k.Client(stack.auth), address, secrets.token_urlsafe(18))
        if status != 200:
            problems.append(f"{address.split('@')[0][:12]} could not register: {status}")

    def present():
        r = stack.script("pilot-smoke-cleanup.sh", "--count", other)
        listing = docker("run", "--rm", "--network", f"{stack.project}_identity-admin", "--entrypoint", "sh",
                         "alpine/socat@sha256:7f9a06753033f2b7de18edc2353f2c15153413d95a039163c6db270fc7a6c3b0", "-c",
                         "printf 'GET /admin/identities?page_size=1000 HTTP/1.0\\r\\nHost: kratos-admin\\r\\n\\r\\n' | socat -t 30 - TCP:kratos-admin:4434,shut-none")
        return {a for a in made if a in listing.stdout}, r

    r = stack.script("pilot-smoke-cleanup.sh", run)
    left, _ = present()
    if r.returncode != 0:
        problems.append(f"cleanup of the run exited {r.returncode}: {r.stderr[-300:]}")
    if tester not in left:
        problems.append("the tester-like identity was deleted")
    if left & set(made[1:3]):
        problems.append("the run's smoke identities remain")
    if made[3] not in left:
        problems.append("cleanup of one run deleted another run's identity")
    r = stack.script("pilot-smoke-cleanup.sh", "--sweep")
    left, _ = present()
    if r.returncode != 0 or made[3] in left or tester not in left:
        problems.append(f"--sweep left {sorted(left)} with exit {r.returncode}")
    for bad in ("alice@example.test", "smoke@pilot.fbatchex.com", f"xsmoke-{run}-a@pilot.fbatchex.com", f"smoke-{run}-a@other.example"):
        r = stack.script("pilot-smoke-cleanup.sh", bad)
        if r.returncode == 0:
            problems.append(f"an argument was accepted: {bad.split('@')[0][:10]}")
    if tester not in present()[0]:
        problems.append("the tester-like identity was deleted")
    invited = stack.invites.read_text().splitlines()
    if tester not in invited or any(a in invited for a in made[1:]):
        problems.append("the invite list kept a smoke address or lost the tester")
    check("L.4", "smoke_cleanup_deletes_only_smoke_identities", problems)


def main():
    for tool in ("docker", "openssl", "bash"):
        if shutil.which(tool) is None:
            k.fail(f"{tool} is required")
    run = f"{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    project = f"fbx-test-{run}"
    hold = open(MARKER_LOCK, "a")
    fcntl.flock(hold, fcntl.LOCK_EX)
    marker = docker("volume", "inspect", "fbx_postgres").returncode != 0
    if marker:
        made = docker("volume", "create", "--label", "com.docker.compose.project=fbx", "--label", "com.docker.compose.volume=postgres", "fbx_postgres")
        if made.returncode != 0:
            k.fail(f"the marker volume fbx_postgres could not be made: {made.stderr}")
    try:
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            secrets_dir, fixture, invites_dir, keys = tmp / "secrets", tmp / "fixture", tmp / "invites", tmp / "keys"
            for d in (fixture, invites_dir, keys):
                d.mkdir(mode=0o700)
            subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
            page_e2e.feed_certificates(fixture)
            invites = invites_dir / "invites"
            invites.touch(mode=0o600)
            env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_INVITES_DIR": str(invites_dir), "FBX_ENVIRONMENT": "certification",
                   "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "", "FBX_TAG": project,
                   "FBX_PAGE_FIXTURE": str(fixture), "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
            stack = Stack(project, env, invites)
            try:
                stack.up()
                for test in (abandon, totp_reset_unfunded, totp_reset_funded, password_reset):
                    test(stack, keys)
                smoke_cleanup(stack)
                house_resume(stack)
            finally:
                down = stack.compose("down", "-v", "--remove-orphans", "--timeout", "5")
            problems = []
            if down.returncode != 0:
                problems.append(f"the stack was not taken down: {down.stderr[-500:]}")
            if docker("volume", "inspect", "fbx_postgres").returncode != 0:
                problems.append("fbx_postgres gone")
            left = docker("volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={project}").stdout.split()
            if left:
                problems.append(f"the run left the volumes {left}")
            check("L.5", "a_test_run_leaves_the_fbx_projects_volume_alone", problems)
    finally:
        if marker:
            docker("volume", "rm", "fbx_postgres")
        hold.close()
    failed = [n for n, _, p in results if p]
    ran = sorted(n for n, _, _ in results)
    sys.exit(1 if failed or ran != ["L.1", "L.2a", "L.2b", "L.3", "L.3b", "L.4", "L.5", "L.6"] else 0)


if __name__ == "__main__":
    main()
