import argparse
import email
import email.policy
import hashlib
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bech32_bip350
import kratos_flows as k
import try_host

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
DOMAIN = "pilot.fbatchex.com"
RUN = re.compile(r"^[0-9]{8}t[0-9]{6}z-[0-9a-f]{8}$")
ADDRESS = re.compile(r"^smoke-[0-9]{8}t[0-9]{6}z-[0-9a-f]{8}-[ab]@pilot\.fbatchex\.com$")
INNER_PORTS = (4433, 4434, 5432, 8025, 8080, 8081)
ADMIN_PATHS = ("/auth/admin/identities", "/admin/identities", "/auth/admin/courier/messages")
OUTSIDE_PORTS = {22, 80, 443}
CODE_WAIT_S = 120
FILL_WAIT_S = 60
EXPIRY_WAIT_S = 150
ADDRESS_WAIT_S = 120
ADDRESS_POLL_S = 5
PILOT_RAIL = "BTC/bitcoin-testnet4"
TERMS_FILE = "/opt/fbx/state/secrets/launch-terms.json"
SCALES = {"BTC": 8, "USDT": 6}
TESTNET4_TO = "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx"
MAINNET_TO = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
QR_PATH = "/vendor/qrcode.js"
QR_SHA256 = "79ec86f82856005b1c887905cfccfcfbec3821ca61c7fd5a952faa5f778f791c"
FUNDS_CHECKS = (("5.14", "rails_route_answers_exactly_the_pilot_rail_and_its_live_limits"),
                ("5.15", "a_smoke_session_gets_a_ready_testnet4_address_within_120_s"),
                ("5.16", "session_withdrawals_refuse_a_mainnet_address_and_an_unfunded_amount"))
results = []


def run_id(now=None):
    stamp = time.strftime("%Y%m%dt%H%M%Sz", time.gmtime(now))
    return f"{stamp}-{secrets.token_hex(4)}"


def addresses(run):
    if not RUN.fullmatch(run):
        raise ValueError(f"{run} is not a smoke run id")
    pair = tuple(f"smoke-{run}-{side}@{DOMAIN}" for side in "ab")
    if not all(ADDRESS.fullmatch(a) for a in pair):
        raise ValueError(f"{run} makes addresses outside the smoke pattern")
    return pair


def message_to(raw, address):
    m = email.message_from_bytes(raw, policy=email.policy.default)
    return address.lower() in [a.lower() for a in re.findall(r"[\w.+-]+@[\w.-]+", str(m.get("To", "")))]


def code_from_mail(raw):
    m = email.message_from_bytes(raw, policy=email.policy.default)
    part = m.get_body(preferencelist=("plain",))
    text = part.get_content() if part is not None else ""
    codes = re.findall(r"\b(\d{6})\b", text)
    return codes[0] if len(codes) == 1 else None


def verdicts(raw):
    m = email.message_from_bytes(raw, policy=email.policy.default)
    found = {}
    for header in m.get_all("Authentication-Results") or []:
        for method in ("spf", "dkim", "dmarc"):
            hit = re.search(rf"\b{method}=([a-z]+)", str(header), re.IGNORECASE)
            if hit and method not in found:
                found[method] = hit.group(1).upper()
    return found


def verdicts_from_notification(notification):
    receipt = notification.get("receipt", {})
    return {m: receipt.get(f"{m}Verdict", {}).get("status", "").upper() for m in ("spf", "dkim", "dmarc")}


def listening_outside_loopback(ss_output):
    ports = set()
    for line in ss_output.splitlines():
        fields = line.split()
        if len(fields) < 4 or fields[0] != "LISTEN":
            continue
        local = fields[3]
        host, _, port = local.rpartition(":")
        host = host.strip("[]").split("%")[0]
        if host.startswith("127.") or host == "::1":
            continue
        ports.add(int(port))
    return ports


def docker_ports_outside_loopback(lines):
    ports = set()
    for line in lines.splitlines():
        for mapping in line.split(","):
            hit = re.match(r"\s*(\[?[0-9a-f.:]*\]?):(\d+)->", mapping)
            if hit and not (hit.group(1).startswith("127.") or hit.group(1) == "[::1]"):
                ports.add(int(hit.group(2)))
    return ports


def rule_problems(groups):
    problems, seen = [], set()
    for group in groups.get("SecurityGroups", []):
        for rule in group.get("IpPermissions", []):
            ranges = [r["CidrIp"] for r in rule.get("IpRanges", [])] + [r["CidrIpv6"] for r in rule.get("Ipv6Ranges", [])]
            if rule.get("IpProtocol") != "tcp" or rule.get("FromPort") != rule.get("ToPort") or rule.get("UserIdGroupPairs") \
                    or rule.get("PrefixListIds"):
                problems.append(f"unexpected rule {rule.get('IpProtocol')} {rule.get('FromPort')}-{rule.get('ToPort')}")
                continue
            port = rule["FromPort"]
            if port not in OUTSIDE_PORTS:
                problems.append(f"unexpected rule tcp {port}")
            elif port == 22 and (len(ranges) != 1 or not ranges[0].endswith("/32")):
                problems.append(f"tcp 22 is open to {ranges}, not one /32")
            elif port in (80, 443) and len(ranges) != 1:
                problems.append(f"tcp {port} is open to {ranges}, not one range")
            seen.add(port)
    if seen != OUTSIDE_PORTS:
        problems.append(f"the rules open {sorted(seen)}, not 22, 80 and 443")
    return problems


def check(number, name, problems):
    results.append((number, name, problems))
    print(f"{'FAIL' if problems else 'PASS'} {number} {name}{': ' + '; '.join(problems) if problems else ''}", flush=True)


class Pilot:
    def __init__(self, origin, config):
        self.origin, self.config = origin.rstrip("/"), config
        self.auth = self.origin + "/auth"
        self.ip = self.tf("output", "-raw", "exchange_public_ip").strip()
        self.mail_bucket = self.tf("output", "-raw", "mail_bucket").strip()

    def tf(self, *args):
        r = subprocess.run(["bash", str(AWS / "pilot-tf.sh"), *args], capture_output=True, text=True, timeout=600, check=False)
        if r.returncode != 0:
            sys.exit(f"FAIL: pilot-tf.sh {' '.join(args)} exited {r.returncode}")
        return r.stdout

    def ssh(self, command, check=True):
        r = subprocess.run(["ssh", "-o", f"UserKnownHostsFile={self.config / 'pilot-exchange-known_hosts'}", "-o", "StrictHostKeyChecking=yes",
                            "-o", "BatchMode=yes", "-i", str(self.config / "try-host-ssh"), f"admin@{self.ip}", command],
                           capture_output=True, text=True, timeout=900, check=False)
        if check and r.returncode != 0:
            raise RuntimeError(f"on the host, {command.split()[2] if command.startswith('sudo -n') else command[:40]} exited {r.returncode}: {r.stderr[-300:]}")
        return r

    def aws(self, *args):
        r = subprocess.run(["aws", *args], capture_output=True, text=True, timeout=300, check=False)
        if r.returncode != 0:
            raise RuntimeError(f"aws {args[0]} {args[1]} exited {r.returncode}: {r.stderr[-300:]}")
        return r.stdout

    def mails(self, address, since):
        listing = json.loads(self.aws("s3api", "list-objects-v2", "--bucket", self.mail_bucket, "--output", "json") or "{}")
        found = []
        for item in sorted(listing.get("Contents", []), key=lambda o: o["LastModified"]):
            if item["LastModified"] < since:
                continue
            with tempfile.NamedTemporaryFile() as f:
                self.aws("s3api", "get-object", "--bucket", self.mail_bucket, "--key", item["Key"], f.name)
                raw = Path(f.name).read_bytes()
            if message_to(raw, address):
                found.append((item["Key"], raw))
        return found

    def code(self, address, since, seen=()):
        deadline = time.monotonic() + CODE_WAIT_S
        while time.monotonic() < deadline:
            for key, raw in self.mails(address, since):
                if key not in seen and code_from_mail(raw):
                    return key, raw, code_from_mail(raw)
            time.sleep(5)
        return None, None, None


def session_write(client, origin, method, path, body=None):
    v1 = k.Client(origin, client.jar)
    status, session = v1.call("GET", "/v1/session")
    if status != 200:
        return status, session
    return v1.call(method, path, body, extra={"Origin": origin, "X-CSRF-Token": session["csrf"]})


def sign_in(auth, address, password, secret, after):
    c = k.Client(auth)
    flow = k.start(c, "login")
    k.submit(c, "login", flow, {"method": "password", "identifier": address, "password": password})
    status, answer = c.call("GET", "/sessions/whoami")
    if status == 403 and isinstance(answer, dict) and answer.get("flow"):
        status, flow = c.call("GET", f"/self-service/login/flows?id={answer['flow']}")
        k.submit(c, "login", flow, {"method": "totp", "totp_code": k.totp(secret, k.step_after(after))})
        status, answer = c.call("GET", "/sessions/whoami")
    return c, status, answer


def decimal_units(units, scale):
    digits = str(int(units)).rjust(scale + 1, "0")
    whole, fraction = digits[:-scale], digits[-scale:].rstrip("0")
    return f"{whole}.{fraction}" if fraction else whole


def pilot_rails(terms):
    rails = []
    for rail in terms.get("rails", []):
        asset, _, network = str(rail.get("rail", "")).partition("/")
        if asset not in SCALES:
            continue
        limits = terms.get("limits", {}).get(asset) or {}
        rails.append({"asset": asset, "network": network, "minimum": decimal_units(rail["minimum"], SCALES[asset]),
                      **{key: None if limits.get(field) is None else decimal_units(limits[field], SCALES[asset])
                         for key, field in (("account_day_limit", "day"), ("exchange_day_limit", "exchange_day"))}})
    return rails


def session_account(v1):
    status, answer = v1.call("GET", "/v1/session")
    return answer.get("account") if status == 200 and isinstance(answer, dict) else None


def rails_problems(client, origin, terms):
    if not isinstance(terms.get("limits"), dict):
        return ["the host's terms file carries no limits"]
    want = pilot_rails(terms)
    if [f"{r['asset']}/{r['network']}" for r in want] != [PILOT_RAIL]:
        return [f"the host's terms list {[r['asset'] + '/' + r['network'] for r in want]}, not {PILOT_RAIL} alone"]
    status, answer = k.Client(origin, client.jar).call("GET", "/v1/rails")
    rails = answer.get("rails") if status == 200 and isinstance(answer, dict) else None
    if not isinstance(rails, list) or not all(isinstance(r, dict) for r in rails):
        return [f"/v1/rails answered {status} with no rails list"]
    problems = []
    listed = [f"{r.get('asset')}/{r.get('network')}" for r in rails]
    if listed != [PILOT_RAIL]:
        problems.append(f"/v1/rails lists {listed}, not {PILOT_RAIL} alone")
    for rail in rails:
        if f"{rail.get('asset')}/{rail.get('network')}" == PILOT_RAIL and rail != want[0]:
            problems.append(f"{PILOT_RAIL} answers minimum {rail.get('minimum')}, account day {rail.get('account_day_limit')} and exchange day "
                            f"{rail.get('exchange_day_limit')}, not the terms' {want[0]['minimum']}, {want[0]['account_day_limit']} and "
                            f"{want[0]['exchange_day_limit']}")
    return problems


def testnet4_address(text):
    if not isinstance(text, str):
        return False
    version, program = bech32_bip350.decode("tb", text)
    return version is not None and bech32_bip350.encode("tb", version, program) == text


def address_problems(client, origin):
    v1 = k.Client(origin, client.jar)
    account = session_account(v1)
    if account is None:
        return ["the smoke session names no account"]
    deadline = time.monotonic() + ADDRESS_WAIT_S
    while True:
        status, answer = v1.call("GET", "/v1/deposit-address?asset=BTC&network=bitcoin-testnet4")
        if status != 200 or not isinstance(answer, dict):
            return [f"the deposit address answered {status}"]
        if answer.get("account") != account:
            return ["a deposit-address answer names another account than the session's"]
        if answer.get("state") == "ready":
            break
        if time.monotonic() >= deadline:
            return [f"no ready address within {ADDRESS_WAIT_S} s: the state is {answer.get('state')}"]
        time.sleep(ADDRESS_POLL_S)
    if not testnet4_address(answer.get("address")):
        return ["the ready address is not a Bitcoin testnet4 address"]
    return []


def withdrawal_problems(client, origin, terms):
    v1 = k.Client(origin, client.jar)
    account = session_account(v1)
    if account is None:
        return ["the smoke session names no account"]
    minimum = next((rail.get("minimum") for rail in terms.get("rails", []) if rail.get("rail") == PILOT_RAIL), None)
    if not (isinstance(minimum, str) and minimum.isdigit()):
        return [f"the host's terms give no minimum for {PILOT_RAIL}"]
    status, balance = v1.call("GET", "/v1/balance")
    available = balance.get("btc_available") if status == 200 and isinstance(balance, dict) else None
    if not (isinstance(available, str) and available.isdigit()):
        return [f"the balance answered {status} with no BTC available"]
    problems, ids = [], []
    for what, to, units, want in (("a mainnet address", MAINNET_TO, int(minimum), (400, "address")),
                                  ("an unfunded amount", TESTNET4_TO, int(available) + int(minimum), (409, "insufficient"))):
        client_id = secrets.randbelow(2 ** 53 - 1) + 1
        ids.append(client_id)
        status, answer = session_write(client, origin, "POST", "/v1/withdrawals",
                                       {"asset": "BTC", "network": "bitcoin-testnet4", "to": to, "amount": decimal_units(units, 8),
                                        "client_id": client_id, "expect_account": account})
        got = (status, answer.get("code") if isinstance(answer, dict) else None)
        if got != want:
            problems.append(f"{what} answered {got[0]} {got[1]}, not {want[0]} {want[1]}")
        if status in (200, 201) and isinstance(answer, dict) and "id" in answer:
            cancelled, _ = session_write(client, origin, "DELETE", f"/v1/withdrawals/{answer['id']}", {"expect_account": account})
            if cancelled != 200:
                problems.append(f"the cancel of the accepted withdrawal {answer['id']} answered {cancelled}")
    status, history = v1.call("GET", "/v1/withdrawals")
    if status != 200 or not isinstance(history, dict):
        problems.append(f"/v1/withdrawals answered {status}")
    elif history.get("account") != account:
        problems.append("/v1/withdrawals names another account than the session's")
    elif any(isinstance(w, dict) and w.get("client_id") in ids for w in history.get("withdrawals") or []):
        problems.append("/v1/withdrawals lists a request the smoke expected refused")
    return problems


def fetch(origin, path):
    try:
        r = urllib.request.build_opener(k.NoRedirect()).open(urllib.request.Request(origin + path, method="GET"), timeout=30)
    except urllib.error.HTTPError as e:
        r = e
    return r.status, r.headers.get("Content-Security-Policy"), r.read()


def pilot_csp():
    found = re.findall(r'Content-Security-Policy "([^"]+)"', (AWS / "Caddyfile.pilot.j2").read_text())
    return found[0] if len(found) == 1 else None


def qr_problems(origin):
    want = pilot_csp()
    if want is None:
        return ["deploy/aws/Caddyfile.pilot.j2 does not set exactly one CSP"]
    page_status, page_csp, _ = fetch(origin, "/")
    status, csp, body = fetch(origin, QR_PATH)
    problems = []
    if page_status != 200:
        problems.append(f"/ answered {page_status}")
    if status != 200:
        problems.append(f"{QR_PATH} answered {status}")
    elif hashlib.sha256(body).hexdigest() != QR_SHA256:
        problems.append(f"{QR_PATH} has sha256 {hashlib.sha256(body).hexdigest()}, not the pinned {QR_SHA256}")
    if csp != page_csp or csp != want:
        problems.append(f"{QR_PATH} is served under the CSP {csp!r}, the page under {page_csp!r}, not both under Caddyfile.pilot.j2's")
    return problems


def smoke(pilot, run, phase, lifespan, skip_cleanup):
    a, b = addresses(run)
    users = {a: {"password": secrets.token_urlsafe(18)}, b: {"password": secrets.token_urlsafe(18)}}
    since = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime())
    pilot.ssh(f"sudo -n /opt/fbx/deploy/pilot-smoke-invite.sh add {run}")
    try:
        stranger = f"stranger-{run}@{DOMAIN}"
        c = k.Client(pilot.auth)
        status, answer = k.submit(c, "registration", k.start(c, "registration"),
                                  {"method": "password", "traits": {"email": stranger}, "password": secrets.token_urlsafe(18)})
        check("5.1", "stranger_is_refused_registration",
              [] if status == 403 and isinstance(answer, dict) and answer.get("code") == "invite" else ["a stranger registered"])

        problems = []
        for address, user in users.items():
            c = k.Client(pilot.auth)
            status, answer = k.submit(c, "registration", k.start(c, "registration"),
                                      {"method": "password", "traits": {"email": address}, "password": user["password"]})
            if status != 200:
                problems.append(f"{address[:-len(DOMAIN) - 1]} registration answered {status}")
                continue
            key, raw, code = pilot.code(address, since)
            if code is None:
                problems.append(f"no code for {address.split('-')[-1][0]} within {CODE_WAIT_S} s")
                continue
            user["mail"] = raw
            flow = k.start(c, "verification")
            status, answer = k.submit(c, "verification", flow, {"method": "code", "email": address})
            key2, _, code = pilot.code(address, since, seen={key})
            status, answer = k.submit(c, "verification", answer, {"method": "code", "code": code}) if code else (0, {})
            if status != 200 or answer.get("state") != "passed_challenge":
                problems.append(f"the code did not verify {address.split('-')[-1][0]}: {status}")
        check("5.2", "invited_addresses_register_and_verify_with_the_ses_code", problems)

        problems = []
        raw = users[a].get("mail")
        if raw is None:
            problems.append("no mail for a to judge")
        else:
            for method, verdict in sorted(verdicts(raw).items() or [("spf", "MISSING")]):
                if verdict != "PASS":
                    problems.append(f"{method} verdict {verdict}")
            if set(verdicts(raw)) != {"spf", "dkim", "dmarc"}:
                problems.append(f"the stored mail gives verdicts for {sorted(verdicts(raw))} only")
        check("5.3", "mail_passes_spf_dkim_and_dmarc", problems)

        problems = []
        for address, user in users.items():
            c = k.Client(pilot.auth)
            k.submit(c, "login", k.start(c, "login"), {"method": "password", "identifier": address, "password": user["password"]})
            flow = k.start(c, "settings")
            secret = next((n["attributes"]["text"]["text"] for n in flow["ui"]["nodes"] if n["attributes"].get("id") == "totp_secret_key"), None)
            if secret is None:
                problems.append("no totp method in the settings flow")
                continue
            user["secret"], user["step"] = secret, k.step_after(0)
            status, answer = k.submit(c, "settings", flow, {"method": "totp", "totp_code": k.totp(secret, user["step"])})
            c, status, answer = sign_in(pilot.auth, address, user["password"], secret, user["step"])
            if status != 200 or answer.get("authenticator_assurance_level") != "aal2":
                problems.append(f"password and TOTP did not reach aal2: {status}")
            user["client"] = c
        check("5.4", "users_enrol_totp_and_sign_in_with_password_and_totp", problems)

        problems = []
        if all("client" in u for u in users.values()):
            for user in users.values():
                status, answer = session_write(user["client"], pilot.origin, "POST", "/v1/faucet")
                if status != 200:
                    problems.append(f"the faucet answered {status}")
            price = try_host.coinbase_ticks()
            for address, side in ((a, "sell"), (b, "buy")):
                status, answer = session_write(users[address]["client"], pilot.origin, "POST", "/v1/orders",
                                               {"client_id": 1, "side": side, "price": price, "lots": 1, "tif": "gtc"})
                if status != 200 or answer.get("reply") != "accepted":
                    problems.append(f"the {side} answered {status}: {answer}")
            deadline, filled = time.monotonic() + FILL_WAIT_S, set()
            while time.monotonic() < deadline and filled != {a, b}:
                for address, user in users.items():
                    v1 = k.Client(pilot.origin, user["client"].jar)
                    status, session = v1.call("GET", "/v1/session")
                    opened = session.get("opened", {}) if isinstance(session, dict) else {}
                    status, history = v1.call("GET", f"/v1/history?from_gen={opened.get('gen')}&from_seq={opened.get('seq')}")
                    if status == 200 and any(e["kind"] == "fill" for e in history.get("entries", [])):
                        filled.add(address)
                time.sleep(2)
            if filled != {a, b}:
                problems.append(f"no fill in either history within {FILL_WAIT_S} s")
            for user in users.values():
                status, balance = k.Client(pilot.origin, user["client"].jar).call("GET", "/v1/balance")
                if status != 200 or balance.get("usdt_available") == "10000000000" and balance.get("btc_available") == "10000000":
                    problems.append("a balance did not move after the fill")
        else:
            problems.append("5.4 left no signed-in pair to trade")
        check("5.5", "a_sells_b_buys_and_both_see_the_fill_and_balances", problems)

        problems = []
        for port in INNER_PORTS:
            try:
                with socket.create_connection((pilot.ip, port), timeout=5):
                    problems.append(f"{port} accepts a connection")
            except OSError:
                pass
        for path in ADMIN_PATHS:
            status, _ = k.Client(pilot.origin).call("GET", path)
            if status != 404:
                problems.append(f"{path} answers {status}, not 404")
        check("5.6", "kratos_admin_and_inner_ports_are_closed_from_outside", problems)

        problems = []
        instance = pilot.tf("output", "-raw", "exchange_instance_id").strip()
        groups = json.loads(pilot.aws("ec2", "describe-instances", "--region", "us-east-1", "--instance-ids", instance,
                                      "--query", "Reservations[0].Instances[0].SecurityGroups[].GroupId", "--output", "json"))
        problems += rule_problems(json.loads(pilot.aws("ec2", "describe-security-groups", "--region", "us-east-1", "--group-ids", *groups, "--output", "json")))
        extra = listening_outside_loopback(pilot.ssh("sudo -n ss -tlnH").stdout) - OUTSIDE_PORTS
        extra |= docker_ports_outside_loopback(pilot.ssh("sudo -n docker ps --format '{{.Ports}}'").stdout) - OUTSIDE_PORTS
        problems += [f"the host listens on {p} outside loopback" for p in sorted(extra)]
        check("5.7", "live_bounds_match_the_plan", problems)

        problems = []
        if all("client" in u for u in users.values()):
            pilot.ssh(f"sudo -n /opt/fbx/deploy/pilot-reset-identity.sh revoke {b}")
            if users[b]["client"].call("GET", "/sessions/whoami")[0] != 401:
                problems.append("b still signed in after revocation")
            if users[a]["client"].call("GET", "/sessions/whoami")[0] != 200:
                problems.append("revoking b signed a out too")
            c, status, _ = sign_in(pilot.auth, b, users[b]["password"], users[b]["secret"], users[b]["step"])
            if status != 200:
                problems.append(f"b could not sign in again: {status}")
            users[b]["client"] = c
        else:
            problems.append("5.4 left no signed-in pair")
        check("5.9", "revoked_session_signs_out_and_sign_in_works_again", problems)

        problems = []
        if "client" in users[a]:
            status, who = users[a]["client"].call("GET", "/sessions/whoami")
            span = (time.mktime(time.strptime(who["expires_at"][:19], "%Y-%m-%dT%H:%M:%S")) -
                    time.mktime(time.strptime(who["authenticated_at"][:19], "%Y-%m-%dT%H:%M:%S"))) if status == 200 else None
            want = int(lifespan[:-1]) * (60 if lifespan.endswith("m") else 3600)
            if span is None or abs(span - want) > 60:
                problems.append(f"the session lasts {span} s, not {lifespan}")
            elif lifespan.endswith("m"):
                time.sleep(EXPIRY_WAIT_S)
                if users[a]["client"].call("GET", "/sessions/whoami")[0] != 401:
                    problems.append(f"whoami 200 after {EXPIRY_WAIT_S} s")
                if k.Client(pilot.origin, users[a]["client"].jar).call("GET", "/v1/session")[0] == 200:
                    problems.append("the page still shows a session")
                c, status, _ = sign_in(pilot.auth, a, users[a]["password"], users[a]["secret"], users[a]["step"])
                if status != 200:
                    problems.append(f"a could not sign in again: {status}")
                users[a]["client"] = c
        else:
            problems.append("5.4 left no session to time")
        check("5.10", "expired_session_signs_out_and_sign_in_works_again", problems)

        problems = []
        env = pilot.ssh("sudo -n cat /opt/fbx/host.env").stdout
        for name in ("FBX_EXCHANGE_IMAGE", "FBX_MINIO_IMAGE", "FBX_CHRONY_IMAGE", "FBX_FRONT_IMAGE"):
            ref = next((l.split("=", 1)[1] for l in env.splitlines() if l.startswith(name + "=")), "")
            if not re.fullmatch(r"688090942172\.dkr\.ecr\.us-east-1\.amazonaws\.com/fbx-[a-z]+@sha256:[0-9a-f]{64}", ref):
                problems.append(f"{name} is not a pilot registry digest")
                continue
            pulled = pilot.ssh(f"sudo -n sh -c 'docker image rm -f {ref} >/dev/null; docker pull -q {ref}'", check=False)
            if pulled.returncode != 0:
                problems.append(f"pull of {ref.split('/')[1].split('@')[0]} denied")
        check("5.11", "host_pulls_each_image_with_the_certification_role", problems)

        status, _ = k.Client(pilot.origin).call("POST", "/v1/faucet", extra={"Origin": pilot.origin})
        if phase == "production":
            problems = [] if status == 404 else ["the faucet route answers under production"]
        else:
            problems = [] if status != 404 else ["the faucet route is absent under certification"]
        check("5.13", "faucet_route_follows_the_phase", problems)

        try:
            terms = json.loads(pilot.ssh(f"sudo -n cat {TERMS_FILE}").stdout)
        except ValueError:
            terms = {}
        holder = users[a].get("client")
        if holder is None:
            for number, name in FUNDS_CHECKS:
                check(number, name, ["5.4 left no session for a"])
        else:
            check(*FUNDS_CHECKS[0], rails_problems(holder, pilot.origin, terms))
            check(*FUNDS_CHECKS[1], address_problems(holder, pilot.origin))
            check(*FUNDS_CHECKS[2], withdrawal_problems(holder, pilot.origin, terms))
        check("5.17", "the_page_serves_the_pinned_qr_file_under_the_same_csp", qr_problems(pilot.origin))
    finally:
        for user in users.values():
            if "client" in user:
                session_write(user["client"], pilot.origin, "DELETE", "/v1/orders")
        if not skip_cleanup:
            pilot.ssh(f"sudo -n /opt/fbx/deploy/pilot-smoke-cleanup.sh {run}", check=False)
    counted = pilot.ssh(f"sudo -n /opt/fbx/deploy/pilot-smoke-cleanup.sh --count {run}", check=False).stdout.split()
    left = (int(counted[0]), int(counted[3])) if len(counted) > 3 and counted[0].isdigit() and counted[3].isdigit() else None
    if left is None:
        check("5.12", "the_run_leaves_no_smoke_identity_and_no_smoke_invite", ["the count of the run's identities could not be read"])
    else:
        check("5.12", "the_run_leaves_no_smoke_identity_and_no_smoke_invite",
              [f"{left[0]} identities of run {run} remain"] * bool(left[0]) + [f"{left[1]} invites of run {run} remain"] * bool(left[1]))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("origin")
    parser.add_argument("--phase", choices=("certification", "production"), default="certification")
    parser.add_argument("--lifespan", choices=("2m", "24h"), default="24h")
    parser.add_argument("--skip-cleanup", action="store_true")
    args = parser.parse_args()
    for tool in ("ssh", "aws", "terraform", "bash"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    if args.origin.rstrip("/") != f"https://{DOMAIN}":
        sys.exit(f"FAIL: the smoke runs against https://{DOMAIN} alone, not {args.origin}")
    config = Path(os.environ.get("FBX_PILOT_CONFIG", Path.home() / ".config" / "fbx"))
    run = run_id()
    print(f"run {run}", flush=True)
    try:
        smoke(Pilot(args.origin, config), run, args.phase, args.lifespan, args.skip_cleanup)
    except RuntimeError as e:
        print(f"FAIL: {e}")
        sys.exit(1)
    failed = [n for n, _, p in results if p]
    sys.exit(1 if failed or len(results) != 16 else 0)


if __name__ == "__main__":
    main()
