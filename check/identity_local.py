import re
import secrets
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fbx_request
sys.path.insert(0, str(Path(__file__).resolve().parent / "page_e2e"))
import clients
import kratos_flows as k
import page_e2e

ROOT = Path(__file__).resolve().parent.parent
FILES = ["-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(ROOT / "deploy" / "compose.identity.yaml"),
         "-f", str(ROOT / "deploy" / "compose.invites.yaml"), "-f", str(ROOT / "check" / "smoke.compose.yaml"),
         "-f", str(ROOT / "check" / "page_e2e.compose.yaml")]
ORIGIN = "http://127.0.0.1:8080"
MAIL_WAIT_S = 60
JOIN_WINDOW_S = 61
READY_WAIT_S = 120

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
