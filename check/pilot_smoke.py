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
import threading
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
PILOT_ACCOUNT = "688090942172"
CUSTODY_GROUP = "fbx-pilot-cert-custody"
CUSTODY_PORT = 9443
CUSTODY_PROFILE = f"arn:aws:iam::{PILOT_ACCOUNT}:instance-profile/{CUSTODY_GROUP}"
CERT_TF = ROOT / "deploy" / "pilot-cert" / "tf.sh"
CODE_WAIT_S = 120
FILL_WAIT_S = 60
EXPIRY_WAIT_S = 150
ADDRESS_WAIT_S = 120
ADDRESS_POLL_S = 5
PILOT_RAIL = "BTC/bitcoin-testnet4"
TERMS_FILE = "/opt/fbx/state/secrets/launch-terms.json"
PILOT_MINIMUM_SATS = 10000
PILOT_RAIL_ANSWER = {"asset": "BTC", "network": "bitcoin-testnet4", "minimum": "0.0001", "account_day_limit": "0.0005",
                     "exchange_day_limit": "0.0005"}
PILOT_TERMS_RAILS = [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": None}]
PILOT_TERMS_BTC = {"ceiling": "2100000000000000", "day": "50000", "exchange_day": "50000", "net": "50000"}
WITHDRAWAL_STATES = ("requested", "sending", "in_flight", "completed", "cancelled", "failed")
WITHDRAWAL_ENDS = ("completed", "cancelled", "failed")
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


def addresses_outside_loopback(ss_output):
    found = set()
    for line in ss_output.splitlines():
        fields = line.split()
        if len(fields) < 4 or fields[0] != "LISTEN":
            continue
        local = fields[3]
        host, _, port = local.rpartition(":")
        host = host.strip("[]").split("%")[0]
        if host.startswith("127.") or host == "::1":
            continue
        found.add((host, int(port)))
    return found


def listening_outside_loopback(ss_output):
    return {port for _, port in addresses_outside_loopback(ss_output)}


def docker_addresses_outside_loopback(lines):
    found = set()
    for line in lines.splitlines():
        for mapping in line.split(","):
            hit = re.match(r"\s*(\[?[0-9a-f.:]*\]?):(\d+)->", mapping)
            if hit and not (hit.group(1).startswith("127.") or hit.group(1) == "[::1]"):
                found.add((hit.group(1).strip("[]"), int(hit.group(2))))
    return found


def docker_ports_outside_loopback(lines):
    return {port for _, port in docker_addresses_outside_loopback(lines)}


def custody_group(custody, vpc):
    found = custody.get("SecurityGroups", [])
    if not found:
        return None, []
    if len(found) != 1 or found[0].get("GroupName") != CUSTODY_GROUP or found[0].get("VpcId") != vpc or found[0].get("OwnerId") != PILOT_ACCOUNT:
        named = [(g.get("GroupId"), g.get("VpcId"), g.get("OwnerId")) for g in found]
        return None, [f"the groups named {CUSTODY_GROUP} are {named}, not one in {vpc} owned by {PILOT_ACCOUNT}"]
    return found[0]["GroupId"], []


def planned_custody_rule(rule, custody_id):
    pairs = [(p.get("GroupId"), p.get("UserId")) for p in rule.get("UserIdGroupPairs", [])]
    return custody_id is not None and (rule.get("IpProtocol"), rule.get("FromPort"), rule.get("ToPort")) == ("tcp", CUSTODY_PORT, CUSTODY_PORT) \
        and pairs == [(custody_id, PILOT_ACCOUNT)] and not rule.get("IpRanges") and not rule.get("Ipv6Ranges") and not rule.get("PrefixListIds")


def rule_problems(groups, custody_id=None):
    problems, seen = [], set()
    for group in groups.get("SecurityGroups", []):
        for rule in group.get("IpPermissions", []):
            ranges = [r["CidrIp"] for r in rule.get("IpRanges", [])] + [r["CidrIpv6"] for r in rule.get("Ipv6Ranges", [])]
            if rule.get("UserIdGroupPairs"):
                if not planned_custody_rule(rule, custody_id):
                    sources = [p.get("GroupId") for p in rule["UserIdGroupPairs"]] + ranges
                    problems.append(f"unexpected rule {rule.get('IpProtocol')} {rule.get('FromPort')}-{rule.get('ToPort')} from {sources}")
                continue
            if rule.get("IpProtocol") != "tcp" or rule.get("FromPort") != rule.get("ToPort") or rule.get("PrefixListIds"):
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


def carrier_problems(carriers, vpc):
    if carriers is None:
        return [f"the interfaces that carry {CUSTODY_GROUP} were not read"]
    state = (carriers.get("state") or {}).get("cert_custody_instance_id", {}).get("value")
    if not isinstance(state, str) or not re.fullmatch(r"i-[0-9a-f]{17}", state):
        return [f"the custody state names no cert_custody_instance_id ({state!r}), so no instance may carry {CUSTODY_GROUP}"]
    interfaces = (carriers.get("interfaces") or {}).get("NetworkInterfaces", [])
    hosts = {h.get("InstanceId"): h for r in (carriers.get("instances") or {}).get("Reservations", []) for h in r.get("Instances", [])}
    problems = []
    if len(interfaces) != 1:
        held = [(n.get("NetworkInterfaceId"), (n.get("Attachment") or {}).get("InstanceId")) for n in interfaces]
        problems.append(f"{len(interfaces)} interfaces carry {CUSTODY_GROUP} {held}, not one on the custody instance {state}")
    for n in interfaces:
        attachment = n.get("Attachment") or {}
        on = attachment.get("InstanceId")
        if n.get("RequesterManaged") is not False or n.get("InterfaceType") != "interface" or n.get("Status") != "in-use" \
                or attachment.get("Status") != "attached" or attachment.get("InstanceOwnerId") != PILOT_ACCOUNT or n.get("VpcId") != vpc or on != state:
            problems.append(f"the interface {n.get('NetworkInterfaceId')} carries {CUSTODY_GROUP} on {on}, not attached to the custody instance {state} in {vpc}")
            continue
        host = hosts.get(on, {})
        name = {t.get("Key"): t.get("Value") for t in host.get("Tags", [])}.get("Name")
        profile = (host.get("IamInstanceProfile") or {}).get("Arn")
        status = (host.get("State") or {}).get("Name")
        if name != CUSTODY_GROUP or profile != CUSTODY_PROFILE or host.get("VpcId") != vpc or status in (None, "shutting-down", "terminated"):
            problems.append(f"{on}, which carries {CUSTODY_GROUP}, is not the custody instance: Name {name!r}, profile {profile!r}, "
                            f"VPC {host.get('VpcId')!r}, state {status!r}")
    return problems


def bounds_problems(instance, groups, custody, carriers, ss_output, docker_output):
    custody_id, problems = custody_group(custody, instance.get("vpc"))
    problems += rule_problems(groups, custody_id)
    custody_open = any(planned_custody_rule(rule, custody_id) for group in groups.get("SecurityGroups", []) for rule in group.get("IpPermissions", []))
    if custody_open:
        problems += carrier_problems(carriers, instance.get("vpc"))
    extra = {}
    for host, port in addresses_outside_loopback(ss_output) | docker_addresses_outside_loopback(docker_output):
        if port in OUTSIDE_PORTS or (port == CUSTODY_PORT and custody_open and host == instance.get("ip")):
            continue
        extra.setdefault(port, set()).add(host)
    for port in sorted(extra):
        where = f" on {sorted(extra[port])}" if port == CUSTODY_PORT else ""
        problems.append(f"the host listens on {port} outside loopback{where}")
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

    def cert_tf(self, *args):
        r = subprocess.run(["bash", str(CERT_TF), *args], capture_output=True, text=True, timeout=600, check=False)
        if r.returncode != 0:
            sys.exit(f"FAIL: deploy/pilot-cert/tf.sh {' '.join(args)} exited {r.returncode}")
        return r.stdout

    def ssh(self, command, check=True):
        r = subprocess.run(["ssh", "-o", f"UserKnownHostsFile={self.config / 'pilot-exchange-known_hosts'}", "-o", "StrictHostKeyChecking=yes",
                            "-o", "BatchMode=yes", "-i", str(self.config / "try-host-ssh"), f"admin@{self.ip}", command],
                           capture_output=True, text=True, timeout=900, check=False)
        if r.returncode == 255:
            raise RuntimeError(f"ssh could not reach the host {self.ip} (exit 255), so the run stops: {r.stderr[-300:].strip()}")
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
    status, session = v1.ready("GET", "/v1/session")
    if status != 200:
        return status, session
    return v1.ready(method, path, body, extra={"Origin": origin, "X-CSRF-Token": session["csrf"]})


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


def session_account(v1):
    status, answer = v1.ready("GET", "/v1/session")
    return answer.get("account") if status == 200 and isinstance(answer, dict) else None


def host_terms(pilot):
    read = pilot.ssh(f"sudo -n cat {TERMS_FILE}", check=False)
    if read.returncode != 0:
        return None, [f"the host's terms file {TERMS_FILE} could not be read: cat exited {read.returncode}: {read.stderr[-300:].strip()}"]
    try:
        terms = json.loads(read.stdout)
    except ValueError:
        return None, [f"the host's terms file {TERMS_FILE} is not JSON"]
    return (terms, []) if isinstance(terms, dict) else (None, [f"the host's terms file {TERMS_FILE} is not a JSON object"])


def rails_problems(client, origin, terms):
    problems = []
    if terms is not None and terms.get("rails") != PILOT_TERMS_RAILS:
        problems.append(f"the host's terms file lists the rails {terms.get('rails')}, not the plan's {PILOT_TERMS_RAILS}")
    if terms is not None and (not isinstance(terms.get("limits"), dict) or terms["limits"].get("BTC") != PILOT_TERMS_BTC):
        problems.append(f"the host's terms file has the BTC limits {(terms.get('limits') or {}).get('BTC')}, not the plan's {PILOT_TERMS_BTC}")
    status, answer = k.Client(origin, client.jar).ready("GET", "/v1/rails")
    rails = answer.get("rails") if status == 200 and isinstance(answer, dict) else None
    if not isinstance(rails, list) or not all(isinstance(r, dict) for r in rails):
        return problems + [f"/v1/rails answered {status} with no rails list"]
    listed = [f"{r.get('asset')}/{r.get('network')}" for r in rails]
    if listed != [PILOT_RAIL]:
        problems.append(f"/v1/rails lists {listed}, not {PILOT_RAIL} alone")
    for rail in rails:
        if f"{rail.get('asset')}/{rail.get('network')}" == PILOT_RAIL and rail != PILOT_RAIL_ANSWER:
            problems.append(f"{PILOT_RAIL} answers minimum {rail.get('minimum')}, account day {rail.get('account_day_limit')} and exchange day "
                            f"{rail.get('exchange_day_limit')}, not the plan's {PILOT_RAIL_ANSWER['minimum']}, "
                            f"{PILOT_RAIL_ANSWER['account_day_limit']} and {PILOT_RAIL_ANSWER['exchange_day_limit']}")
    return problems


def testnet4_address(text):
    if not isinstance(text, str):
        return False
    version, program = bech32_bip350.decode("tb", text)
    return version is not None and bech32_bip350.encode("tb", version, program) == text


def read_within(origin, jar, path, timeout):
    opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar), k.NoRedirect())
    box = []

    def read():
        try:
            try:
                r = opener.open(urllib.request.Request(origin + path, headers={"Accept": "application/json"}), timeout=timeout)
            except urllib.error.HTTPError as e:
                r = e
            box.append((r.status, r.read()))
        except OSError as e:
            box.append(e)

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    reader.join(timeout)
    if reader.is_alive() or not box:
        raise TimeoutError(f"{path} gave no whole answer within {timeout:.1f} s")
    if isinstance(box[0], OSError):
        raise box[0]
    status, raw = box[0]
    try:
        return status, json.loads(raw)
    except ValueError:
        return status, None


def address_problems(client, origin):
    account = session_account(k.Client(origin, client.jar))
    if account is None:
        return ["the smoke session names no account"]
    deadline, state = time.monotonic() + ADDRESS_WAIT_S, None
    while True:
        left = deadline - time.monotonic()
        if left <= 0:
            return [f"no ready address within {ADDRESS_WAIT_S} s: the state is {state}"]
        try:
            status, answer = read_within(origin, client.jar, "/v1/deposit-address?asset=BTC&network=bitcoin-testnet4", left)
        except OSError:
            return [f"no ready address within {ADDRESS_WAIT_S} s: the last read had no answer in time"]
        if time.monotonic() > deadline:
            return [f"the address answer came after the {ADDRESS_WAIT_S} s deadline"]
        if status != 200 or not isinstance(answer, dict):
            return [f"the deposit address answered {status}"]
        if answer.get("account") != account:
            return ["a deposit-address answer names another account than the session's"]
        state = answer.get("state")
        if state == "ready":
            break
        time.sleep(max(0, min(ADDRESS_POLL_S, deadline - time.monotonic())))
    if not testnet4_address(answer.get("address")):
        return ["the ready address is not a Bitcoin testnet4 address"]
    return []


def withdrawal_record(item):
    return isinstance(item, dict) and all(type(item.get(f)) is int for f in ("id", "client_id")) and item.get("state") in WITHDRAWAL_STATES


def withdrawal_history(v1, account):
    items, before = [], None
    while True:
        status, page = v1.ready("GET", "/v1/withdrawals?limit=100" + ("" if before is None else f"&before={before}"))
        if status != 200 or not isinstance(page, dict):
            return None, f"/v1/withdrawals answered {status}"
        if page.get("account") != account:
            return None, "/v1/withdrawals names another account than the session's"
        rows = page.get("withdrawals")
        if not isinstance(rows, list) or not all(withdrawal_record(r) for r in rows) or "next" not in page:
            return None, "/v1/withdrawals is not a list of withdrawal records with a next field"
        items += rows
        following = page["next"]
        if following is None:
            return items, None
        if type(following) is not int or (before is not None and following >= before):
            return None, f"/v1/withdrawals gives the next cursor {following!r} after {before!r}"
        before = following


def reconciled(client, origin, account, sent):
    v1 = k.Client(origin, client.jar)
    try:
        items, error = withdrawal_history(v1, account)
    except OSError as e:
        items, error = None, f"/v1/withdrawals had no answer ({type(e).__name__})"
    if error:
        return [f"{error}, so the client_ids {sent} are unresolved"]
    taken = [w for w in items if w["client_id"] in sent]
    problems = [f"withdrawal {w['id']} (client_id {w['client_id']}) was taken, not refused" for w in taken]
    for item in taken:
        if item["state"] not in WITHDRAWAL_ENDS:
            try:
                session_write(client, origin, "DELETE", f"/v1/withdrawals/{item['id']}", {"expect_account": account})
            except OSError as e:
                problems.append(f"the cancel of withdrawal {item['id']} had no answer: {type(e).__name__}")
    if taken:
        try:
            items, error = withdrawal_history(v1, account)
        except OSError as e:
            items, error = None, f"/v1/withdrawals had no answer ({type(e).__name__})"
        if error:
            return problems + [f"{error}, so withdrawals {[w['id'] for w in taken]} are unresolved"]
        states = {w["id"]: w["state"] for w in items}
        problems += [f"withdrawal {w['id']} is unresolved: {states.get(w['id'])}" for w in taken if states.get(w["id"]) not in WITHDRAWAL_ENDS]
    return problems


def withdrawal_problems(client, origin):
    v1 = k.Client(origin, client.jar)
    account = session_account(v1)
    if account is None:
        return ["the smoke session names no account"]
    status, balance = v1.ready("GET", "/v1/balance")
    held = (balance.get("btc_available"), balance.get("btc_held")) if status == 200 and isinstance(balance, dict) else None
    if held != ("0", "0"):
        return [f"the smoke account is not unfunded (balance {status}, BTC available and held {held}), so nothing was sent"]
    problems, sent = [], []
    try:
        for what, to, want in (("a mainnet address", MAINNET_TO, (400, "address")), ("an unfunded amount", TESTNET4_TO, (409, "insufficient"))):
            client_id = secrets.randbelow(2 ** 53 - 1) + 1
            sent.append(client_id)
            status, answer = session_write(client, origin, "POST", "/v1/withdrawals",
                                           {"asset": "BTC", "network": "bitcoin-testnet4", "to": to,
                                            "amount": decimal_units(PILOT_MINIMUM_SATS, 8), "client_id": client_id, "expect_account": account})
            got = (status, answer.get("code") if isinstance(answer, dict) else None)
            if got != want:
                problems.append(f"{what} answered {got[0]} {got[1]}, not {want[0]} {want[1]}")
    except OSError as e:
        problems.append(f"a withdrawal request had no answer: {type(e).__name__}")
    finally:
        problems += reconciled(client, origin, account, sent)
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

        terms, unread = host_terms(pilot)
        holder = users[a].get("client")
        if holder is None:
            for (number, name), extra in zip(FUNDS_CHECKS, (unread, [], [])):
                check(number, name, extra + ["5.4 left no session for a"])
        else:
            check(*FUNDS_CHECKS[0], unread + rails_problems(holder, pilot.origin, terms))
            check(*FUNDS_CHECKS[1], address_problems(holder, pilot.origin))
            check(*FUNDS_CHECKS[2], withdrawal_problems(holder, pilot.origin))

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
                    status, session = v1.ready("GET", "/v1/session")
                    opened = session.get("opened", {}) if isinstance(session, dict) else {}
                    status, history = v1.ready("GET", f"/v1/history?from_gen={opened.get('gen')}&from_seq={opened.get('seq')}")
                    if status == 200 and any(e["kind"] == "fill" for e in history.get("entries", [])):
                        filled.add(address)
                time.sleep(2)
            if filled != {a, b}:
                problems.append(f"no fill in either history within {FILL_WAIT_S} s")
            for user in users.values():
                status, balance = k.Client(pilot.origin, user["client"].jar).ready("GET", "/v1/balance")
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

        instance_id = pilot.tf("output", "-raw", "exchange_instance_id").strip()
        instance = json.loads(pilot.aws("ec2", "describe-instances", "--region", "us-east-1", "--instance-ids", instance_id, "--query",
                                        "Reservations[0].Instances[0].{groups: SecurityGroups[].GroupId, vpc: VpcId, ip: PrivateIpAddress}",
                                        "--output", "json"))
        groups = json.loads(pilot.aws("ec2", "describe-security-groups", "--region", "us-east-1", "--group-ids", *instance["groups"], "--output", "json"))
        custody = json.loads(pilot.aws("ec2", "describe-security-groups", "--region", "us-east-1", "--filters", f"Name=group-name,Values={CUSTODY_GROUP}",
                                       f"Name=vpc-id,Values={instance['vpc']}", f"Name=owner-id,Values={PILOT_ACCOUNT}", "--output", "json"))
        custody_id, _ = custody_group(custody, instance["vpc"])
        carriers = None
        if custody_id is not None:
            interfaces = json.loads(pilot.aws("ec2", "describe-network-interfaces", "--region", "us-east-1", "--filters", f"Name=group-id,Values={custody_id}",
                                              "--output", "json"))
            on = sorted({(n.get("Attachment") or {}).get("InstanceId") for n in interfaces.get("NetworkInterfaces", [])} - {None})
            hosts = json.loads(pilot.aws("ec2", "describe-instances", "--region", "us-east-1", "--instance-ids", *on, "--output", "json")) if on else {}
            carriers = {"interfaces": interfaces, "instances": hosts, "state": json.loads(pilot.cert_tf("output", "-json") or "{}")}
        check("5.7", "live_bounds_match_the_plan",
              bounds_problems(instance, groups, custody, carriers, pilot.ssh("sudo -n ss -tlnH").stdout,
                              pilot.ssh("sudo -n docker ps --format '{{.Ports}}'").stdout))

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
                if k.Client(pilot.origin, users[a]["client"].jar).ready("GET", "/v1/session")[0] == 200:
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


def run_smoke(pilot, run, phase, lifespan, skip_cleanup):
    results.clear()
    try:
        smoke(pilot, run, phase, lifespan, skip_cleanup)
    except RuntimeError as e:
        print(f"FAIL: {e}")
        return 1
    failed = [n for n, _, p in results if p]
    return 1 if failed or len(results) != 16 else 0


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
    sys.exit(run_smoke(Pilot(args.origin, config), run, args.phase, args.lifespan, args.skip_cleanup))


if __name__ == "__main__":
    main()
