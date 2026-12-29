import base64
import calendar
import hashlib
import hmac
import http.cookiejar
import json
import os
import re
import secrets
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "page_e2e"))
import clients

BUDGET = Path(__file__).resolve().parent.parent / "crates" / "fbx-budget" / "src" / "lib.rs"

ROOT = Path(__file__).resolve().parent.parent
KRATOS = "oryd/kratos@sha256:2a13bb8d362c7a7ae33bd7c0f5168aee46921f15c916a06346db91c06dc76643"
MAILPIT = "axllent/mailpit@sha256:0790692be935ea4420d085694f7985b1f692ca6a8771ab0e0bd8ba75ac180498"
STACK = ["-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(ROOT / "deploy" / "compose.identity.yaml"),
         "-f", str(ROOT / "deploy" / "compose.invites.yaml")]
FILES = [*STACK, "-f", str(ROOT / "check" / "smoke.compose.yaml"), "-f", str(ROOT / "check" / "kratos.compose.yaml")]
PER_FLOW = {"id", "issued_at", "expires_at", "request_url", "updated_at", "created_at"}


def fail(message):
    sys.exit(f"FAIL: {message}")


def passed(message):
    print(f"PASS: {message}")


class Client:
    def __init__(self, base, jar=None):
        self.base = base
        self.jar = jar if jar is not None else http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar), NoRedirect())
        self.set_cookies = []
        self.headers = {}

    def call(self, method, path, body=None, extra=None, *, timeout=30):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.base + path, data=data, method=method,
                                     headers={"Accept": "application/json", "Content-Type": "application/json", **(extra or {})})
        try:
            r = self.opener.open(req, timeout=timeout)
        except urllib.error.HTTPError as e:
            r = e
        raw = r.read()
        self.set_cookies = r.headers.get_all("Set-Cookie") or []
        self.headers = {k.lower(): v for k, v in r.headers.items()}
        try:
            answer = json.loads(raw) if raw else None
        except json.JSONDecodeError:
            answer = raw.decode(errors="replace")
        return r.status, answer

    def ready(self, method, path, body=None, extra=None, tries=None, wait=None):
        if tries is None or wait is None:
            text = BUDGET.read_text()
            tries = clients.tries(text) if tries is None else tries
            wait = clients.budget_seconds(text, "RETRY_AFTER") if wait is None else wait
        status, answer, _ = clients.until_answered(lambda: (*self.call(method, path, body, extra), self.headers), tries, wait)
        return status, answer

    def session_cookie(self):
        return [c for c in self.jar if c.name == "ory_kratos_session"]


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def csrf(flow):
    for node in flow["ui"]["nodes"]:
        if node["attributes"].get("name") == "csrf_token":
            return node["attributes"]["value"]
    fail(f"flow {flow.get('id')} has no csrf_token node")


def message_ids(flow):
    ids = [m["id"] for m in (flow.get("ui", {}).get("messages") or [])]
    for node in flow.get("ui", {}).get("nodes", []):
        ids += [m["id"] for m in node.get("messages") or []]
    return ids


def start(client, kind, query=""):
    status, flow = client.call("GET", f"/self-service/{kind}/browser{query}")
    if status != 200:
        fail(f"starting a {kind} flow answered {status}: {flow}")
    return flow


def submit(client, kind, flow, body):
    return client.call("POST", f"/self-service/{kind}?flow={flow['id']}", {**body, "csrf_token": csrf(flow)})


def totp(secret, step):
    key = base64.b32decode(secret.upper() + "=" * (-len(secret) % 8))
    digest = hmac.new(key, struct.pack(">Q", step), hashlib.sha1).digest()
    offset = digest[-1] & 0x0F
    return f"{(struct.unpack('>I', digest[offset:offset + 4])[0] & 0x7FFFFFFF) % 1_000_000:06d}"


def step_after(after):
    while True:
        now = time.time()
        if now // 30 > after and now % 30 <= 20:
            return int(now // 30)
        time.sleep(0.5)


def wrong_code(secret):
    now = int(time.time() // 30)
    near = {totp(secret, s) for s in range(now - 2, now + 3)}
    return next(c for c in ("000000", "111111", "222222", "333333", "444444", "555555") if c not in near)


def normalised(flow):
    def walk(value):
        if isinstance(value, dict):
            return {k: ("<typed>" if k == "value" and value.get("name") in ("csrf_token", "identifier") else walk(v))
                    for k, v in value.items()}
        if isinstance(value, list):
            return [walk(v) for v in value]
        if isinstance(value, str):
            return re.sub(r"flow=[0-9a-f-]{36}", "flow=<per-flow>", value)
        return value
    return {k: ("<per-flow>" if k in PER_FLOW else walk(v)) for k, v in flow.items()}


def mails(mailpit, to):
    with urllib.request.urlopen(f"{mailpit}/api/v1/search?query={urllib.request.quote('to:' + to)}", timeout=30) as r:
        found = json.loads(r.read())["messages"]
    out = []
    for m in sorted(found, key=lambda m: m["Created"]):
        with urllib.request.urlopen(f"{mailpit}/api/v1/message/{m['ID']}", timeout=30) as r:
            out.append(json.loads(r.read()))
    return out


def settled_mail(admin, mailpit, to, count):
    for _ in range(120):
        pending = []
        for status in ("queued", "processing"):
            with urllib.request.urlopen(f"{admin}/admin/courier/messages?status={status}", timeout=30) as r:
                pending += json.loads(r.read())
        got = mails(mailpit, to) if not pending else []
        if not pending and len(got) >= count:
            time.sleep(1)
            got = mails(mailpit, to)
            if len(got) != count:
                fail(f"with Kratos's courier queue empty, {to} has {len(got)} email(s), not exactly {count}")
            return got
        time.sleep(0.5)
    fail(f"{to} did not get {count} email(s) with Kratos's courier queue empty within 60 s")


def stack_config(env):
    r = subprocess.run(["docker", "compose", "-p", "fbx-kratos-config", *STACK, "config", "--format", "json"], env=env,
                       capture_output=True, text=True, timeout=120)
    if r.returncode != 0:
        fail(f"docker compose cannot read the identity stack: {r.stderr}")
    return json.loads(r.stdout)


def check_secrets(secrets_dir):
    held = [l for l in (secrets_dir / "kratos.env").read_text().splitlines() if l.startswith("SECRETS_COOKIE=")]
    if len(held) != 1 or not re.fullmatch(r"SECRETS_COOKIE=[0-9a-f]{64}", held[0]):
        fail("make-secrets must write exactly one SECRETS_COOKIE of 64 hex characters into kratos.env")
    config = (ROOT / "deploy" / "kratos" / "kratos.yml").read_text()
    if re.search(r"^secrets:", config, re.MULTILINE):
        fail("deploy/kratos/kratos.yml holds a secrets key; Kratos's secrets come only from make-secrets")
    passed("make-secrets writes Kratos's cookie secret, 64 hex characters, and the committed config holds no secrets key")


def check_pins(config):
    services = config["services"]
    for name in ("kratos", "kratos-migrate"):
        if services[name]["image"] != KRATOS:
            fail(f"{name} runs {services[name]['image']}, not the spec's {KRATOS}")
    mail_networks = sorted(services["mailpit"].get("networks") or {})
    if mail_networks != ["identity-store", "mail"]:
        fail(f"Mailpit joins {mail_networks}, not exactly identity-store and mail")
    sharing = sorted(n for n, s in services.items() if n != "mailpit" and "mail" in (s.get("networks") or {}))
    if sharing:
        fail(f"{sharing} share Mailpit's own network, where the verification codes are read")
    if services["mailpit"]["image"] != MAILPIT:
        fail(f"mailpit runs {services['mailpit']['image']}, not {MAILPIT}")
    kratos_networks = sorted(services["kratos"].get("networks") or {})
    if kratos_networks != ["identity-admin", "identity-store"]:
        fail(f"Kratos joins {kratos_networks}, not exactly identity-admin and identity-store")
    for name in kratos_networks:
        if config["networks"][name].get("internal") is not True:
            fail(f"the {name} network is not internal")
    if services["kratos"].get("network_mode"):
        fail("Kratos shares another service's network namespace")
    def namespace(name, seen=()):
        mode = services[name].get("network_mode") or ""
        if mode == "host" or mode.startswith("container:"):
            fail(f"{name} uses network_mode {mode!r}, which the membership check cannot follow")
        if not mode.startswith("service:"):
            return name
        target = mode.removeprefix("service:")
        if target in seen:
            fail(f"{name} is in a network_mode loop")
        return namespace(target, (*seen, name))

    joined = {n for n, s in services.items() if "identity-admin" in (s.get("networks") or {})}
    members = sorted(n for n in services if namespace(n) in joined)
    if members != ["exchange", "front", "kratos"]:
        fail(f"identity-admin is reached by {members}, not exactly kratos, exchange and the front in its namespace")
    if services["kratos"].get("ports"):
        fail("the stack publishes a Kratos port")
    passed("Kratos v26.2.0 and Mailpit run by digest; Kratos joins only the internal identity-admin and identity-store networks, identity-admin is reached only by kratos, exchange and the front in its namespace, and no Kratos port is published")


def compose(project, env, *args, check=True, timeout=600):
    return subprocess.run(["docker", "compose", "-p", project, *FILES, *args], env=env, capture_output=True,
                          text=True, check=check, timeout=timeout)


def port(project, env, service, inner):
    out = compose(project, env, "port", service, str(inner)).stdout.strip()
    m = re.fullmatch(r"127\.0\.0\.1:(\d+)", out)
    if not m:
        fail(f"{service}:{inner} is not published on 127.0.0.1: {out!r}")
    return int(m.group(1))


def invite(path, email):
    replacement = path.with_name("invites.new")
    replacement.write_text(path.read_text() + email + "\n")
    os.replace(replacement, path)


def flows(kratos, admin, mailpit, restart, invites):
    email = f"victim-{secrets.token_hex(6)}@example.test"
    password = secrets.token_urlsafe(18)

    c = Client(kratos)
    flow = start(c, "registration")
    status, answer = submit(c, "registration", flow, {"method": "password", "traits": {"email": email}, "password": password})
    admin_status, identities = Client(admin).call("GET", "/admin/identities")
    if status != 403 or not isinstance(answer, dict) or answer.get("code") != "invite" \
            or admin_status != 200 or not isinstance(identities, list) \
            or any(identity.get("traits", {}).get("email", "").lower() == email.lower() for identity in identities):
        fail(f"an unlisted registration must be 403 invite and absent from Kratos: {status} {answer}; {admin_status} {identities}")
    passed("an unlisted registration is 403 invite and Kratos has no identity for the address")

    read_status, read_flow = c.call("GET", f"/self-service/registration/flows?id={flow['id']}")
    nodes = [n for n in read_flow.get("ui", {}).get("nodes", []) if n.get("attributes", {}).get("name") == "traits.email"]
    if read_status != 200 or read_flow.get("ui", {}).get("messages") or len(nodes) != 1 \
            or "value" in nodes[0]["attributes"] or nodes[0].get("messages"):
        fail(f"refused registration changed its flow: {read_status} {read_flow}")
    passed("refused registration leaves its flow unchanged")

    invite(invites, email)
    control = Client(kratos)
    control_flow = start(control, "registration")
    control_status, control_answer = submit(control, "registration", control_flow,
                                            {"method": "password", "traits": {"email": email}, "password": "x"})
    read_status, read_flow = control.call("GET", f"/self-service/registration/flows?id={control_flow['id']}")
    nodes = [n for n in read_flow.get("ui", {}).get("nodes", []) if n.get("attributes", {}).get("name") == "traits.email"]
    if control_status != 400 or read_status != 200 or len(nodes) != 1 \
            or not (nodes[0]["attributes"].get("value") == email or nodes[0].get("messages") or read_flow.get("ui", {}).get("messages")):
        fail(f"invalid listed registration must leave a trace in its flow: {control_status} {control_answer}; {read_status} {read_flow}")
    passed("an invalid listed registration leaves a trace in its flow")

    status, answer = submit(c, "registration", flow, {"method": "password", "traits": {"email": email}, "password": password})
    if status != 200 or answer.get("session") or c.session_cookie():
        fail(f"a registration must answer 200 with no session: {status} {answer}")
    passed("a registration answers with no session and sets no session cookie")
    passed("the same registration succeeds after its address is listed without restarting the exchange")

    mixed_email = f"case-{secrets.token_hex(6)}@example.test"
    invite(invites, mixed_email)
    mixed = Client(kratos)
    mixed_flow = start(mixed, "registration")
    status, answer = submit(mixed, "registration", mixed_flow,
                            {"method": "password", "traits": {"email": mixed_email.upper()}, "password": password})
    if status != 200 or answer.get("session") or mixed.session_cookie():
        fail(f"a differently cased listed address must register: {status} {answer}")
    passed("a listed address registers in a different letter case")

    handle = secrets.token_hex(6)
    original = chr(64).join((f"p.{handle}+first", "gmail.com"))
    alias = chr(64).join((f"P{handle}+second", "GOOGLEMAIL.COM"))
    for address in (original, alias.lower()):
        invite(invites, address)
    alias_check = Client(kratos)
    alias_flow = start(alias_check, "registration")
    status, answer = submit(alias_check, "registration", alias_flow,
                            {"method": "password", "traits": {"email": original}, "password": password})
    if status != 200 or answer.get("identity", {}).get("traits", {}).get("email") != original:
        fail(f"registration with an alias did not preserve its delivery address (HTTP {status})")
    settled_mail(admin, mailpit, original, 1)
    alias_check = Client(kratos)
    alias_flow = start(alias_check, "registration")
    status, answer = submit(alias_check, "registration", alias_flow,
                            {"method": "password", "traits": {"email": alias}, "password": password})
    if status != 400 or answer.get("code") != "signup_address":
        fail(f"signup with the same normalised mailbox answered HTTP {status} with {answer.get('code')}")
    passed("Gmail case, plus and dot aliases share one sign-up while mail goes to the supplied address")

    first = settled_mail(admin, mailpit, email, 1)[0]
    words = " ".join([first.get("Subject", ""), first.get("Text", ""), first.get("HTML", "")])
    if not re.search(r"\b\d{6}\b", first.get("Text", "")):
        fail(f"the verification email carries no six-digit code: {first.get('Text')!r}")
    if re.search(r"https?:|://|<a\b|href", words, re.IGNORECASE):
        fail(f"the verification email carries a link: {words!r}")
    passed("the verification email carries a code and no link")

    unverified = Client(kratos)
    flow = start(unverified, "login")
    status, answer = submit(unverified, "login", flow, {"method": "password", "identifier": email, "password": password})
    error = answer.get("error", {}) if isinstance(answer, dict) else {}
    later = [c for c in (error.get("details", {}).get("continue_with") or [])
             if c.get("action") == "show_verification_ui" and c.get("flow", {}).get("verifiable_address") == email]
    if status != 403 or error.get("id") != "session_verified_address_required" or not later or unverified.session_cookie():
        fail(f"a login before verification must be 403 session_verified_address_required with a continue_with verification flow for that address, and no session: {status} {answer}")
    sent = settled_mail(admin, mailpit, email, 2)
    codes = [re.findall(r"\b(\d{6})\b", m.get("Text", "")) for m in sent]
    if len({m["ID"] for m in sent}) != 2 or [len(c) for c in codes] != [1, 1]:
        fail(f"the refused login must send a second email of its own, with one code: {codes}")
    passed("a login before the address is verified gets 403 session_verified_address_required, a verification flow for that address to continue with, a second code email of its own, and no session")

    answers = []
    for who in (email, f"nobody-{secrets.token_hex(6)}@example.test"):
        other = Client(kratos)
        flow = start(other, "login")
        status, answer = submit(other, "login", flow, {"method": "password", "identifier": who, "password": "wrong-" + password})
        if status != 400 or message_ids(answer) != [4000006]:
            fail(f"a wrong password must answer 400 with only message 4000006: {status} {answer}")
        answers.append(json.dumps(normalised(answer), sort_keys=True))
    if answers[0] != answers[1]:
        fail(f"a wrong password for an unverified identity is not the unknown-email answer:\n{answers[0]}\n{answers[1]}")
    passed("a wrong password for that identity answers 4000006, the same as for an unknown email but for per-flow ids and times")

    unlisted = f"unlisted-{secrets.token_hex(6)}@example.test"
    flow = start(c, "verification")
    status, answer = submit(c, "verification", flow, {"method": "code", "email": unlisted})
    if status != 403 or not isinstance(answer, dict) or answer.get("code") != "invite":
        fail(f"verification for an unlisted address must be 403 invite: {status} {answer}")
    read_status, read_flow = c.call("GET", f"/self-service/verification/flows?id={flow['id']}")
    if read_status != 200 or read_flow.get("state") != "choose_method":
        fail(f"refused verification changed its flow: {read_status} {read_flow}")
    passed("refused verification leaves its flow at choose_method")
    settled_mail(admin, mailpit, unlisted, 0)
    passed("verification for an unlisted address is 403 invite and Mailpit has no message for it")

    flow = start(c, "verification")
    lifespan = calendar.timegm(time.strptime(flow["expires_at"][:19], "%Y-%m-%dT%H:%M:%S")) - \
        calendar.timegm(time.strptime(flow["issued_at"][:19], "%Y-%m-%dT%H:%M:%S"))
    if abs(lifespan - 45 * 60) > 1:
        fail(f"a verification flow lives {lifespan} s, not 45 minutes")
    seen = {m["ID"] for m in mails(mailpit, email)}
    status, answer = submit(c, "verification", flow, {"method": "code", "email": email})
    if status != 200 or answer.get("state") != "sent_email":
        fail(f"asking for a verification code answered {status} {answer}")
    new = [m for m in settled_mail(admin, mailpit, email, len(seen) + 1) if m["ID"] not in seen]
    code = re.search(r"\b(\d{6})\b", new[0]["Text"]).group(1)
    status, answer = submit(c, "verification", answer, {"method": "code", "code": code})
    if status != 200 or answer.get("state") != "passed_challenge":
        fail(f"the code did not verify the address: {status} state={answer.get('state')} messages={answer.get('ui', {}).get('messages')} mails={len(mails(mailpit, email))}")
    passed("a verification flow lives 45 minutes, and its emailed code verifies the address")

    flow = start(c, "login")
    status, answer = submit(c, "login", flow, {"method": "password", "identifier": email, "password": password})
    if status != 200 or answer["session"]["authenticator_assurance_level"] != "aal1":
        fail(f"the login after verification must give an AAL1 session: {status} {answer}")
    cookie = [h for h in c.set_cookies if h.startswith("ory_kratos_session=")]
    if len(cookie) != 1:
        fail(f"the login set {len(cookie)} session cookies")
    attrs = {a.strip().split("=", 1)[0].lower(): a.strip() for a in cookie[0].split(";")[1:]}
    if "httponly" not in attrs or attrs.get("samesite", "").lower() != "samesite=lax" or "domain" in attrs or "secure" in attrs:
        fail(f"the session cookie must be HttpOnly, SameSite=Lax, host-only, and without Secure on one machine (--dev): {cookie[0]}")
    passed("the first session is the login after verification: AAL1, its cookie HttpOnly, SameSite=Lax, host-only, and without Secure on one machine (--dev)")

    flow = start(c, "settings")
    status, answer = submit(c, "settings", flow, {"method": "password", "password": secrets.token_urlsafe(18)})
    if status != 403 or answer.get("code") != "aal":
        fail(f"an AAL1 session must not change the password: {status} {answer}")
    passed("through the proxy, an AAL1 session cannot change the password (403 aal)")

    status, answer = c.call("GET", "/sessions/whoami")
    if status != 200 or answer["authenticator_assurance_level"] != "aal1":
        fail(f"whoami at AAL1 before TOTP answered {status} {answer}")
    flow = start(c, "settings")
    secret = next((n["attributes"]["text"]["text"] for n in flow["ui"]["nodes"]
                   if n["attributes"].get("id") == "totp_secret_key"), None)
    if secret is None:
        fail("the settings flow offers no TOTP secret")
    enrolled = step_after(0)
    status, answer = submit(c, "settings", flow, {"method": "totp", "totp_code": totp(secret, enrolled)})
    if status != 200 or answer.get("state") != "success":
        fail(f"adding TOTP at AAL1 answered {status} {answer}")
    status, answer = c.call("GET", "/sessions/whoami")
    if status != 200 or answer["authenticator_assurance_level"] != "aal2":
        fail(f"the session that enrolled TOTP must be AAL2: {status} {answer}")
    passed("an AAL1 session with no second factor adds TOTP through the settings flow, which makes that session AAL2")

    c = Client(kratos)
    flow = start(c, "login")
    status, answer = submit(c, "login", flow, {"method": "password", "identifier": email, "password": password})
    step_up = answer.get("redirect_browser_to", "") if isinstance(answer, dict) else ""
    if status != 422 or answer.get("error", {}).get("id") != "browser_location_change_required" \
            or not step_up.endswith("/self-service/login/browser?aal=aal2") or not c.session_cookie():
        fail(f"a password login after TOTP must leave an AAL1 session and send the browser to the AAL2 login: {status} {answer}")
    step_ups = []
    for path in ("/sessions/whoami", "/self-service/settings/browser"):
        status, answer = c.call("GET", path)
        if status != 403 or answer.get("code") != "aal" or not answer.get("flow"):
            fail(f"{path} from an AAL1 session after TOTP must be the proxy's 403 aal with an AAL2 login flow: {status} {answer}")
        if not any(cookie.name.startswith("csrf_token") for cookie in c.jar):
            fail(f"after {path}'s step-up the browser must hold the flows' CSRF cookie: {[k.name for k in c.jar]}")
        step_ups.append(answer["flow"])
    passed("once TOTP is enrolled, a password login leaves an AAL1 session and sends the browser to the AAL2 login (422), and that session's whoami and settings flow answer the proxy's 403 aal with an AAL2 login flow, its CSRF cookie in the browser")

    status, flow = c.call("GET", f"/self-service/login/flows?id={step_ups[-1]}")
    if status != 200 or flow.get("requested_aal") != "aal2":
        fail(f"the step-up's flow must be an AAL2 login flow: {status} {flow}")
    status, answer = submit(c, "login", flow, {"method": "totp", "totp_code": wrong_code(secret)})
    if status != 400 or 4000008 not in message_ids(answer):
        fail(f"a wrong TOTP code must answer 400 with message 4000008: {status} {answer}")
    passed("a wrong TOTP code answers 4000008")
    step = step_after(enrolled)
    status, flow = c.call("GET", f"/self-service/login/flows?id={step_ups[-1]}")
    status, answer = submit(c, "login", flow, {"method": "totp", "totp_code": totp(secret, step)})
    if status != 200:
        fail(f"the AAL2 login with TOTP answered {status} {answer}")
    status, answer = c.call("GET", "/sessions/whoami")
    if status != 200 or answer["authenticator_assurance_level"] != "aal2":
        fail(f"after the TOTP login whoami must be AAL2: {status} {answer}")
    passed("the step-up's own AAL2 login flow, completed with the TOTP code, makes the session AAL2")

    v1 = Client(kratos.rsplit("/auth", 1)[0], c.jar)
    status, answer = v1.ready("GET", "/v1/session")
    if status != 200 or not re.fullmatch(r"[0-9a-f]{32}", str(answer.get("account"))) \
            or not re.fullmatch(r"[0-9a-f]{64}", str(answer.get("csrf"))) or v1.headers.get("cache-control") != "no-store":
        fail(f"through the front, the AAL2 session's GET /v1/session must give its account and CSRF token, no-store: {status} {answer} {v1.headers}")
    account, token = answer["account"], answer["csrf"]
    status, answer = v1.ready("POST", "/v1/faucet", extra={"Origin": "http://127.0.0.1:8080"})
    if status != 403 or answer.get("code") != "csrf":
        fail(f"a session write without its CSRF token must be 403 csrf: {status} {answer}")
    status, answer = v1.ready("POST", "/v1/faucet", extra={"Origin": "http://127.0.0.1:8080", "X-CSRF-Token": token})
    if status != 200 or answer.get("reply") != "done":
        fail(f"the faucet claim with the token and the page origin must be done: {status} {answer}")
    status, answer = v1.ready("GET", "/v1/balance")
    if status != 200 or answer.get("usdt_available") != "10000000000" or answer.get("btc_available") != "10000000":
        fail(f"the new account must hold the faucet's 10,000 USDT and 0.1 BTC: {status} {answer}")
    status, again = v1.ready("GET", "/v1/session")
    if status != 200 or again.get("account") != account:
        fail(f"the same session must keep its account: {status} {again}")
    passed("through the front, the AAL2 session's GET /v1/session opens its account and gives its CSRF token (no-store); a write without the token is 403 csrf; with it and the page origin the faucet credits 10,000 USDT and 0.1 BTC")

    flow = start(c, "settings")
    status, answer = submit(c, "settings", flow, {"totp_unlink": True})
    if status != 400 or answer.get("code") != "body":
        fail(f"a removal that names no method must be 400 body, so Kratos never picks the strategy from the field: {status} {answer}")
    flow = start(c, "settings")
    status, answer = submit(c, "settings", flow, {"method": "totp", "totp_unlink": True})
    if status != 403 or answer.get("code") != "aal":
        fail(f"removing the identity's only second factor must be 403 aal: {status} {answer}")
    e = Client(kratos)
    flow = start(e, "login")
    submit(e, "login", flow, {"method": "password", "identifier": email, "password": password})
    status, answer = e.call("GET", "/sessions/whoami")
    if status != 403 or answer.get("code") != "aal":
        fail(f"after the refused removals a password login must still need the second factor: {status} {answer}")
    status, flow = e.call("GET", f"/self-service/login/flows?id={answer['flow']}")
    status, answer = submit(e, "login", flow, {"method": "totp", "totp_code": totp(secret, step_after(step))})
    status, answer = e.call("GET", "/sessions/whoami")
    if status != 200 or answer["authenticator_assurance_level"] != "aal2":
        fail(f"the next sign-in must still reach AAL2 with the same TOTP: {status} {answer}")
    passed("through the proxy, a removal naming no method is 400 body and removing the only second factor is 403 aal; the factor stays, and the next sign-in reaches AAL2 with it")

    restart()
    status, answer = c.call("GET", "/sessions/whoami")
    if status != 200 or answer["authenticator_assurance_level"] != "aal2":
        fail(f"after Kratos restarts, the session must still be AAL2: {status} {answer}")
    passed("after Kratos restarts, the AAL2 session still holds, so its cookie secret outlives the process")

    status, answer = c.call("GET", "/self-service/logout/browser")
    if status != 200 or not answer.get("logout_token"):
        fail(f"starting a logout answered {status} {answer}")
    status, _ = c.call("GET", f"/self-service/logout?token={answer['logout_token']}")
    if status != 204:
        fail(f"the logout answered {status}")
    status, _ = c.call("GET", "/sessions/whoami")
    if status != 401:
        fail(f"after logout whoami answered {status}")
    passed("Kratos's logout flow ends the session")

    f = Client(kratos)
    flow = start(f, "login")
    submit(f, "login", flow, {"method": "password", "identifier": email, "password": password})
    status, answer = f.call("GET", "/self-service/logout/browser")
    if status != 200 or not answer.get("logout_token"):
        fail(f"an AAL1 session must be able to start a logout: {status} {answer}")
    f.call("GET", f"/self-service/logout?token={answer['logout_token']}")
    status, answer = f.call("GET", "/sessions/whoami")
    if status != 401:
        fail(f"after an AAL1 logout whoami must be 401: {status} {answer}")
    passed("an AAL1 session signs out through Kratos's logout flow too")

    d = Client(kratos)
    flow = start(d, "login")
    submit(d, "login", flow, {"method": "password", "identifier": email, "password": password})
    status, answer = d.call("GET", "/sessions/whoami")
    if status != 403 or answer.get("code") != "aal":
        fail(f"a fresh password login must hold an AAL1 session, which the proxy steps up: {status} {answer}")
    restart(secrets.token_hex(32))
    status, answer = d.call("GET", "/sessions/whoami")
    if status != 401:
        fail(f"after a new cookie secret is written to the stack's secrets and Kratos is recreated, an old session cookie must be refused 401: {status} {answer}")
    passed("a new cookie secret in the stack's secrets, with Kratos recreated, refuses an old session cookie: Kratos signs with the secret make-secrets wrote")


def kratos_database_is_private(project, env):
    sql = ("CREATE ROLE fbx_probe NOLOGIN; SELECT "
           "(SELECT coalesce(string_agg(rolname, ',' ORDER BY rolname), '') FROM pg_roles "
           "WHERE NOT rolsuper AND has_database_privilege(oid, 'kratos', 'CONNECT')), "
           "(SELECT coalesce(string_agg(rolname, ',' ORDER BY rolname), '') FROM pg_roles "
           "WHERE NOT rolsuper AND has_database_privilege(oid, 'kratos', 'TEMPORARY')); DROP ROLE fbx_probe;")
    r = compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-tA", "-v", "ON_ERROR_STOP=1", "-c", sql, check=False)
    if r.returncode != 0 or r.stdout.split() != ["kratos|kratos"]:
        fail(f"CONNECT and TEMPORARY on the kratos database must be the kratos role's alone among non-superusers: {r.stdout!r} {r.stderr!r}")
    passed("of every non-superuser role, a fresh one included, only kratos may connect to or make temporary objects in the kratos database")
    plant = compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-v", "ON_ERROR_STOP=1", "-c",
                    "CREATE ROLE fbx_planted; GRANT CONNECT ON DATABASE kratos TO fbx_planted;", check=False)
    if plant.returncode != 0:
        fail(f"could not plant a grant: {plant.stderr}")
    rerun = compose(project, env, "run", "--rm", "-T", "kratos-database", check=False, timeout=300)
    compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-c",
            "REVOKE ALL ON DATABASE kratos FROM fbx_planted; DROP ROLE fbx_planted;", check=False)
    if rerun.returncode == 0 or "fbx_planted" not in rerun.stderr + rerun.stdout:
        fail(f"a rerun of kratos-database must fail, naming a role granted rights on kratos: {rerun.returncode} {rerun.stderr[-1000:]}")
    passed("a rerun of the Kratos database setup refuses a role granted rights on the kratos database, naming it")


def ports_are_private(project, env, image):
    reach = compose(project, env, "exec", "-T", "postgres", "bash", "-c", "getent hosts kratos", check=False)
    if reach.returncode != 0:
        fail(f"postgres cannot even resolve kratos, so the probes below would prove nothing: {reach.stderr}")
    for inner in (4433, 4434):
        r = compose(project, env, "exec", "-T", "postgres", "bash", "-c",
                    f"timeout 5 bash -c 'echo > /dev/tcp/kratos/{inner}'", check=False)
        if r.returncode == 0:
            fail(f"postgres, on Kratos's store network, opened Kratos's port {inner}")
        member = subprocess.run(["docker", "run", "--rm", "--network", f"{project}_identity-admin", "--entrypoint", "bash", image,
                                 "-c", f"timeout 5 bash -c 'echo > /dev/tcp/kratos-admin/{inner}'"],
                                capture_output=True, text=True, timeout=120)
        if member.returncode != 0:
            fail(f"a container on identity-admin cannot open kratos-admin:{inner}, so the refusal above proves nothing: {member.stderr}")
    passed("on identity-admin Kratos's public and admin ports open; from postgres, on Kratos's store network, neither does")


def ready(admin, auth):
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"{admin}/health/ready", timeout=5) as resp:
                kratos_ready = resp.status == 200
        except OSError:
            kratos_ready = False
        if kratos_ready:
            status, answer = Client(auth).call("GET", "/sessions/whoami")
            if status == 401 and isinstance(answer, dict) and answer.get("error", {}).get("code") == 401:
                return
        time.sleep(0.5)
    fail("Kratos, through the exchange's /auth/ proxy, did not answer in 120 s")


def proxy_refusals(auth):
    c = Client(auth)
    flow = start(c, "login")
    req = urllib.request.Request(f"{auth}/self-service/login?flow={flow['id']}", method="POST",
                                 data=b"method=password&identifier=a%40example.test&password=x",
                                 headers={"Content-Type": "application/x-www-form-urlencoded", "Accept": "application/json"})
    try:
        r = c.opener.open(req, timeout=30)
    except urllib.error.HTTPError as e:
        r = e
    answer = json.loads(r.read() or b"null")
    if r.status != 400 or not isinstance(answer, dict) or answer.get("code") != "body":
        fail(f"a form-encoded login through the proxy must be 400 body: {r.status} {answer}")
    for path in ("/admin/identities", "/health/ready", "/self-service/recovery/browser", "/self-service/login/api"):
        status, answer = Client(auth).call("GET", path)
        if status != 404:
            fail(f"/auth{path} must be 404 through the proxy: {status} {answer}")
    passed("through the exchange, the /auth/ proxy refuses a form-encoded flow submission (400 body) and has no admin, health, recovery or API-flow route (404)")


def main():
    for tool in ("docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    project = f"fbx-kratos-{os.getpid()}"
    with tempfile.TemporaryDirectory() as tmp:
        secrets_dir = Path(tmp) / "secrets"
        subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
        invites_dir = Path(tmp) / "invites"
        invites_dir.mkdir(mode=0o700)
        invites = invites_dir / "invites"
        invites.touch(mode=0o600)
        env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_INVITES_DIR": str(invites_dir), "FBX_ENVIRONMENT": "local",
               "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_TAG": project,
               "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
        config = stack_config(env)
        check_pins(config)
        check_secrets(secrets_dir)
        try:
            r = compose(project, env, "up", "-d", "--wait", "--quiet-pull", "--build", "front", "kratos-probe", "mailpit",
                        check=False, timeout=2400)
            if r.returncode != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "60", check=False).stdout
                fail(f"the identity stack did not come up: {r.stderr[-2000:]}\n{logs[-4000:]}")
            auth = f"http://127.0.0.1:{port(project, env, 'exchange', 8081)}/auth"
            admin = f"http://127.0.0.1:{port(project, env, 'kratos-probe', 4434)}"
            mailpit = f"http://127.0.0.1:{port(project, env, 'mailpit', 8025)}"
            ready(admin, auth)
            proxy_refusals(auth)
            ports_are_private(project, env, config["services"]["postgres"]["image"])
            kratos_database_is_private(project, env)

            def restart(new_cookie_secret=None):
                if new_cookie_secret is None:
                    r = compose(project, env, "restart", "kratos", check=False)
                else:
                    held = secrets_dir / "kratos.env"
                    lines = [l for l in held.read_text().splitlines() if not l.startswith("SECRETS_COOKIE=")]
                    held.write_text("\n".join([*lines, f"SECRETS_COOKIE={new_cookie_secret}"]) + "\n")
                    r = compose(project, env, "up", "-d", "--force-recreate", "--no-deps", "kratos", check=False)
                if r.returncode != 0:
                    fail(f"Kratos did not restart: {r.stderr[-2000:]}")
                ready(admin, auth)

            flows(auth, admin, mailpit, restart, invites)
        finally:
            down = compose(project, env, "down", "-v", "--remove-orphans", "--timeout", "5", check=False)
        if down.returncode != 0:
            fail(f"the identity stack was not taken down: {down.stderr[-2000:]}")


if __name__ == "__main__":
    main()
