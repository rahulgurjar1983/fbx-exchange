import base64
import datetime
import hashlib
import hmac
import http.server
import json
import os
import re
import runpy
import secrets
import shlex
import stat
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
MAKER = "80" + "0" * 28 + "01"
HIGH = "90" + "0" * 28 + "02"
LOW = "70" + "0" * 28 + "03"
PARTIAL = "a0" + "0" * 28 + "04"
FRESH = "b0" + "0" * 28 + "05"
IDENTITIES = {"house-maker": (MAKER, 1), "house-momentum": (HIGH, 2), "house-reverter": (LOW, 3), "house-partial": (PARTIAL, 4),
              "house-fresh": (FRESH, 5)}
KEY_WRITES_BURST = 5
NO_ACCOUNT = "0" * 32
SECRET = "JBSWY3DPEHPK3PXP"
CREATED = "2026-12-29T10:00:00Z"


def expect(ok, why):
    if not ok:
        sys.exit(f"FAIL: {why}")


def email(name):
    return f"operator-{name}-1@" + "pilot.fbatchex.com"


def uuid(name):
    return f"00000000-0000-0000-0000-{IDENTITIES[name][1]:012}"


def identity(name, password, *, verified=False):
    address = {"value": email(name), "via": "email", "status": "pending", "verified": False}
    if verified:
        address.update(verified=True, status="completed", verified_at=CREATED)
    return {"id": uuid(name), "traits": {"email": email(name)}, "state": "active", "schema_id": "fbx",
            "verifiable_addresses": [address], "password": password}


def admin(state, request):
    head, _, data = request.partition(b"\r\n\r\n")
    method, url, version = head.splitlines()[0].decode().split()
    assert version == "HTTP/1.0"
    path, _, query = url.partition("?")
    params = urllib.parse.parse_qs(query)
    people = state["identities"]
    if method == "GET" and path == "/admin/identities":
        if address := params.get("credentials_identifier"):
            found = [p for p in people.values() if p["traits"]["email"] == address[0]]
        else:
            found = list(people.values())
        return 200, [{"id": p.get("id"), "traits": p["traits"]} for p in found]
    if method == "DELETE" and path.endswith("/sessions"):
        assert any(path == f"/admin/identities/{p['id']}/sessions" for p in people.values())
        return 204, None
    _, person = next((name, p) for name, p in people.items() if path == f"/admin/identities/{p['id']}")
    if method == "PUT":
        body = json.loads(data)
        assert body["traits"] == person["traits"] and body["schema_id"] == person["schema_id"]
        if "credentials" in body:
            person["password"] = body["credentials"]["password"]["config"]["password"]
            state["resets"] += 1
    elif method == "PATCH":
        assert b"Content-Type: application/json" in head.splitlines()
        addresses = [dict(address) for address in person["verifiable_addresses"]]
        for item in json.loads(data):
            base, index, field = item["path"].rsplit("/", 2)
            assert base == "/verifiable_addresses"
            address = addresses[int(index)]
            op, value = item["op"], item["value"]
            if op == "test":
                return 400, None
            assert field in ("verified", "status", "verified_at")
            if op == "replace" and field not in address:
                return 400, None
            assert op == "replace" or (op == "add" and field == "verified_at")
            address[field] = value
        person["verifiable_addresses"] = addresses
    else:
        assert method == "GET"
    answer = {k: v for k, v in person.items() if k not in ("password", "totp")}
    if params.get("include_credential") == ["totp"] and person.get("totp"):
        answer["credentials"] = {"totp": {"config": {"totp_url": f"otpauth://totp/FBX?secret={person['totp']}"}}}
    return 200, answer


def fake_docker(args):
    command, *args = args
    if command == "ps":
        assert args[:3] == ["-q", "--filter", "label=com.docker.compose.project=fbx"]
        assert args[3] == "--filter"
        label, key, service = args[4].split("=", 2)
        assert (label, key) == ("label", "com.docker.compose.service")
        print(service)
    elif command == "inspect":
        assert args[0] == "-f" and args[-1] == "exchange"
        print("FBX_OPEN_REGISTRATION=false")
    elif command == "exec":
        assert args.pop(0) == "-i"
        read_only = args[0] == "-e"
        if read_only:
            _, setting, *args = args
            name, value = setting.split("=", 1)
            assert name == "PGOPTIONS" and "default_transaction_read_only=on" in value
            os.environ[name] = value
        container, psql, *args = args
        assert (container, psql) == ("postgres", "psql")
        if "-c" in args:
            assert read_only and args[args.index("-c") + 1].lstrip().startswith("SELECT")
        os.execvp(psql, [psql, *args])
    elif command == "run":
        assert args[:6] == ["--rm", "-i", "--network", "fbx_identity-admin", "--entrypoint", "socat"]
        assert args[6].startswith("alpine/socat@sha256:") and args[-1] == "TCP:kratos-admin:4434,shut-none"
        fixture = Path(os.environ["FAKE_HOUSE_STATE"])
        state = json.loads(fixture.read_text())
        status, answer = admin(state, sys.stdin.buffer.read())
        fixture.write_text(json.dumps(state))
        print(f"HTTP/1.0 {status} fixture\r\n\r\n{json.dumps(answer)}")
    else:
        sys.exit("unexpected docker command")


def csrf_of(name):
    return hmac.new(b"csrf-fixture-key", name.encode(), hashlib.sha256).hexdigest()


def keys_route(server, state, method, path, body, headers, session, cookies):
    people = state["identities"]
    log = state.setdefault("log", [])
    log.append(f"{method} {path}")
    if path == "/auth/self-service/logout/browser":
        return (200, {"logout_token": "logout-fixture"}) if session else (401, {})
    if path.startswith("/auth/self-service/logout"):
        if not session or "token=logout-fixture" not in path:
            return 401, {}
        state["signed_out"] = state.get("signed_out", 0) + 1
        return 204, None
    if not session:
        return 401, {"code": "session"}
    if "aal=2" not in cookies:
        return 403, {"code": "aal"}
    account = IDENTITIES[session][0]
    held = state.setdefault("keys", {}).setdefault(account, [])
    if method == "GET":
        return 200, {"keys": [{"id": k["id"], "scope": "trade", "permissions": ["read", "trade"], "withdraw": False,
                               "ranges": [], "state": k["state"], "addresses": [], "pending": None} for k in held]}
    if headers.get("Origin") != server.origin or headers.get("X-CSRF-Token") != csrf_of(session):
        return 403, {"code": "csrf"}
    writes = state.setdefault("writes", {}).setdefault(account, [])
    if len(writes) >= KEY_WRITES_BURST:
        return 429, {"code": "rate"}
    if method == "POST":
        if body != {"scope": "trade", "ranges": []} and body != {"scope": "read", "ranges": []}:
            return 400, {"code": "body"}
        key = {"id": secrets.token_hex(16), "secret": secrets.token_hex(32), "state": "active"}
        held.append(key)
        writes.append("POST")
        return 200, {"id": key["id"], "secret": key["secret"]}
    target = next((k for k in held if path == f"/v1/keys/{k['id']}"), None)
    if target is None:
        return 404, {"code": "not_found"}
    target["state"] = "revoked"
    writes.append("DELETE")
    return 200, {"done": True}


class Public(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.answer("GET", {})

    def do_DELETE(self):
        self.answer("DELETE", {})

    def do_POST(self):
        self.answer("POST", json.loads(self.rfile.read(int(self.headers["Content-Length"]))))

    def answer(self, method, body):
        path, _, query = self.path.partition("?")
        state = json.loads(self.server.fixture.read_text())
        people = state["identities"]
        cookies = self.headers.get("Cookie", "")
        session = next((n for n in people if f"session={n}" in cookies), None)
        cookie = None
        if path.startswith("/v1/keys") or path.startswith("/auth/self-service/logout"):
            status, out = keys_route(self.server, state, method, self.path, body, self.headers, session, cookies)
        elif method == "GET" and path.endswith("/browser"):
            kind = path.split("/")[-2]
            assert kind in ("registration", "login", "settings")
            nodes = [{"attributes": {"name": "csrf_token", "value": "csrf-fixture"}}]
            if kind == "settings":
                assert session and not people[session].get("totp")
                nodes.append({"attributes": {"id": "totp_secret_key", "text": {"text": SECRET}}})
            out = {"id": "01234567-0123-0123-0123-0123456789ab", "ui": {"nodes": nodes}}
            cookie = "csrf=flow"
            status = 200
        elif method == "GET" and path.endswith("/login/flows"):
            assert session and "id=" in query
            out = {"id": "01234567-0123-0123-0123-0123456789ab", "ui": {"nodes": [{"attributes": {"name": "csrf_token", "value": "csrf-fixture"}}]}}
            status = 200
        elif method == "GET" and path.endswith("/sessions/whoami"):
            assert session
            status, out = (200, {"authenticator_assurance_level": "aal2"}) if "aal=2" in cookies else (403, {"flow": "01234567-0123-0123-0123-0123456789ab"})
        elif method == "GET" and path == "/v1/session":
            assert session and "aal=2" in cookies
            account = IDENTITIES[session][0]
            sql(self.server.pg_env, "identity",
                f"INSERT INTO account VALUES ('{uuid(session)}', decode('{account}', 'hex'), 'open') ON CONFLICT (identity) DO NOTHING")
            status, out = 200, {"account": account, "csrf": csrf_of(session), "guest": False}
        else:
            assert method == "POST" and re.fullmatch(r"flow=[0-9a-f-]{36}", query)
            assert "csrf=flow" in cookies and body["csrf_token"] == "csrf-fixture"
            status, out = 200, {}
            if path.endswith("/registration"):
                name = next(n for n in IDENTITIES if body["traits"]["email"] == email(n))
                assert body["method"] == "password" and name not in people
                assert email(name) in self.server.invites.read_text().splitlines()
                people[name] = identity(name, body["password"])
                state["registrations"] += 1
                out = {"identity": {"id": uuid(name)}}
            elif path.endswith("/login") and body["method"] == "password":
                name = next(n for n in people if body["identifier"] == email(n))
                assert people[name]["password"] == body["password"] and people[name]["verifiable_addresses"][0]["verified"]
                cookie = f"session={name}"
            else:
                assert session and body["method"] == "totp"
                codes = set()
                for step in range(int(time.time()) // 30 - 1, int(time.time()) // 30 + 2):
                    mac = hmac.digest(base64.b32decode(SECRET), step.to_bytes(8, "big"), hashlib.sha1)
                    offset = mac[-1] & 15
                    codes.add(f"{(int.from_bytes(mac[offset:offset + 4], 'big') & 0x7fffffff) % 1000000:06d}")
                assert body["totp_code"] in codes
                if state.get("no_aal2") and path.endswith("/login"):
                    status = 422
                elif path.endswith("/settings"):
                    assert not people[session].get("totp")
                    people[session]["totp"] = SECRET
                else:
                    assert path.endswith("/login") and people[session]["totp"] == SECRET
                    cookie = "aal=2"
        self.server.fixture.write_text(json.dumps(state))
        self.send_response(status)
        if cookie:
            self.send_header("Set-Cookie", cookie + "; Path=/")
        self.end_headers()
        if out is not None:
            self.wfile.write(json.dumps(out).encode())


def sql(env, database, statement):
    result = subprocess.run(["psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1", "-d", database, "-c", statement],
                            env=env, capture_output=True, text=True, check=False)
    expect(result.returncode == 0, "the PostgreSQL fixture rejected SQL")
    return result.stdout.strip()


def flows(op, env, out, fixture):
    def run(*args):
        r = op.run("house-account", *args, env=env)
        for person in json.loads(fixture.read_text())["identities"].values():
            expect(person["password"] not in r.stdout + r.stderr, "a password reached output")
        expect(SECRET not in r.stdout + r.stderr and "@pilot.fbatchex.com" not in r.stdout + r.stderr,
               "a TOTP secret or address reached output")
        return r

    def flags():
        return sql(env, "identity", "SELECT encode(account, 'hex') FROM leaderboard_profile WHERE operator ORDER BY account")

    target = out / "house momentum.json"
    before = flags()
    r = run("house-momentum", "--apply", "--out", str(target))
    expect("Kratos did not verify the operator address" not in r.stderr, "fresh creation: Kratos did not verify the operator address")
    expect(r.returncode == 0 and "before 1, after 2" in r.stdout + r.stderr, "creation did not report one operator added")
    held = json.loads(target.read_text())
    people = json.loads(fixture.read_text())["identities"]
    address, = people["house-momentum"]["verifiable_addresses"]
    expect(address["verified"] is True and address["status"] == "completed"
           and datetime.datetime.fromisoformat(address["verified_at"]).utcoffset() == datetime.timedelta(0),
           "fresh creation did not record completed verification with a UTC timestamp")
    expect(stat.S_IMODE(target.stat().st_mode) == 0o600
           and held == {"account": HIGH, "email": email("house-momentum"), "password": people["house-momentum"]["password"], "totp": SECRET}
           and flags() == f"{before}\n{HIGH}", "creation gave wrong credentials or changed the wrong flags")
    r = run("--list")
    expect(r.returncode == 0 and all(s in r.stdout for s in (HIGH[-8:], "house-momentum", CREATED)) and HIGH not in r.stdout,
           "read-only list did not give the suffix, name and creation time")
    r = run("house-momentum", "--apply", "--out", str(target))
    expect(r.returncode != 0 and "exists" in r.stderr and json.loads(target.read_text()) == held, "an existing output was overwritten")
    r = run("house-momentum", "--apply", "--out", str(out / "duplicate"))
    expect(r.returncode != 0 and "--resume" in r.stderr and not (out / "duplicate").exists(), "existing identity passed without resume")
    r = run("house-momentum", "--unmark", "--apply")
    expect(r.returncode == 0 and "before 2, after 1" in r.stdout + r.stderr and flags() == MAKER, "unmark changed the wrong flags")
    r = run("house-momentum", "--unmark", "--apply")
    expect(r.returncode != 0 and "changed 0 rows" in r.stderr and flags() == MAKER, "a zero-row update committed")
    r = run("house-momentum", "--resume", "--apply", "--out", str(out / "resumed"))
    resumed = json.loads((out / "resumed").read_text()) if (out / "resumed").is_file() else {}
    state = json.loads(fixture.read_text())
    expect(r.returncode == 0 and state["registrations"] == 1 and state["resets"] == 1 and resumed.get("totp") == SECRET
           and resumed.get("password") != held["password"] and flags() == f"{MAKER}\n{HIGH}", "resume did not reuse the identity and factor")
    print("PASS: public sign-up, admin verification, TOTP, private output, list, unmark and resume")

    sql(env, "journal", f"""UPDATE journal SET line = jsonb_set(line::jsonb, '{{time}}', '"2099-01-01T00:00:00Z"')::text
        WHERE kind = 'account_opened' AND line::jsonb ->> 'account' = '{MAKER}'""")
    sql(env, "identity", f"UPDATE leaderboard_profile SET hidden = true WHERE account = decode('{HIGH}', 'hex')")
    r = run("house-reverter", "--apply", "--out", str(out / "would-displace"))
    expect(r.returncode != 0 and "marking would change the challenge bot" in r.stderr
           and (out / "would-displace").is_file() and flags() == f"{MAKER}\n{HIGH}",
           "a mark that would displace the maker did not give the bot refusal and keep the credentials")
    sql(env, "journal", f"""UPDATE journal SET line = jsonb_set(line::jsonb, '{{time}}', '"{CREATED}"')::text
        WHERE kind = 'account_opened' AND line::jsonb ->> 'account' = '{MAKER}'""")
    sql(env, "identity", f"UPDATE leaderboard_profile SET hidden = false WHERE account = decode('{HIGH}', 'hex')")
    r = run("house-reverter", "--resume", "--apply", "--out", str(out / "lower"))
    expect(r.returncode == 0 and "before 2, after 3" in r.stdout + r.stderr
           and flags() == f"{LOW}\n{MAKER}\n{HIGH}", "a newer house account with a lower id was not marked")
    r = run("house-maker", "--unmark", "--apply")
    expect(r.returncode != 0 and flags() == f"{LOW}\n{MAKER}\n{HIGH}", "unmark removed the challenge bot")

    partial, target = "house-partial", out / "partial"
    account_query = f"SELECT encode(account, 'hex') FROM account WHERE identity = '{uuid(partial)}' AND state = 'open'"
    before = json.loads(fixture.read_text())
    person = before["identities"][partial]
    expect(not person["verifiable_addresses"][0]["verified"] and "totp" not in person
           and not target.exists() and not sql(env, "identity", account_query),
           "partial recovery fixture already has verification, TOTP, credentials or an account")
    r = run(partial, "--resume", "--apply", "--out", str(target))
    expect("Kratos did not verify the operator address" not in r.stderr, "partial resume: Kratos did not verify the operator address")
    expect(r.returncode == 0 and "before 3, after 4" in r.stdout + r.stderr and target.is_file(),
           "partial resume did not save credentials and mark the account")
    state = json.loads(fixture.read_text())
    recovered = state["identities"][partial]
    saved = json.loads(target.read_text())
    address, = recovered["verifiable_addresses"]
    expect(recovered["id"] == person["id"] and state["registrations"] == before["registrations"]
           and state["resets"] == before["resets"] + 1 and recovered["password"] != person["password"]
           and address["verified"] is True and address["status"] == "completed" and address.get("verified_at")
           and stat.S_IMODE(target.stat().st_mode) == 0o600
           and saved == {"account": PARTIAL, "email": email(partial), "password": recovered["password"], "totp": recovered["totp"]}
           and recovered["totp"] == SECRET and sql(env, "identity", account_query) == PARTIAL
           and flags() == f"{LOW}\n{MAKER}\n{HIGH}\n{PARTIAL}",
           "partial resume did not reset, verify, enrol TOTP and open the account for the original identity")
    print("PASS: resume recovered an unverified identity with no TOTP, exchange account or credential file")

    sql(env, "identity", f"ALTER TABLE leaderboard_profile DROP CONSTRAINT leaderboard_profile_pkey; "
        f"INSERT INTO leaderboard_profile(account, operator) VALUES(decode('{HIGH}', 'hex'), true)")
    r = run("house-momentum", "--unmark", "--apply")
    expect(r.returncode != 0 and "changed 2 rows" in r.stderr and flags() == f"{LOW}\n{MAKER}\n{HIGH}\n{HIGH}\n{PARTIAL}",
           "a two-row update committed")
    print("PASS: a newer lower id can be marked, the bot is protected, and zero- and two-row updates refuse")


def probe_stand_in(base, fixture):
    def call(method, path, cookie="", headers=None, body=None):
        req = urllib.request.Request(base + path, method=method, data=json.dumps(body).encode() if body is not None else None,
                                     headers={"Cookie": cookie, **(headers or {})})
        try:
            with urllib.request.urlopen(req, timeout=10) as response:
                raw = response.read()
                return response.status, json.loads(raw) if raw else None
        except urllib.error.HTTPError as error:
            return error.code, None

    me = "session=house-maker"
    good = {"Origin": base, "X-CSRF-Token": csrf_of("house-maker")}
    form = {"scope": "trade", "ranges": []}
    expect(call("POST", "/v1/keys", "", good, form)[0] == 401, "the stand-in made a key without a session")
    expect(call("POST", "/v1/keys", me, good, form)[0] == 403, "the stand-in made a key for a session below aal2")
    both = me + "; aal=2"
    expect(call("POST", "/v1/keys", both, {"Origin": base}, form)[0] == 403, "the stand-in made a key without the CSRF token")
    expect(call("POST", "/v1/keys", both, {"X-CSRF-Token": csrf_of("house-maker")}, form)[0] == 403, "the stand-in made a key without the origin")
    expect(call("POST", "/v1/keys", both, {**good, "Origin": "http://evil.test"}, form)[0] == 403, "the stand-in accepted a foreign origin")
    expect(call("POST", "/v1/keys", both, {**good, "X-CSRF-Token": csrf_of("house-reverter")}, form)[0] == 403,
           "the stand-in accepted another session's CSRF token")
    expect(call("POST", "/v1/keys", both, good, {**form, "extra": 1})[0] == 400, "the stand-in accepted an unknown field")
    status, made = call("POST", "/v1/keys", both, good, form)
    expect(status == 200 and re.fullmatch("[0-9a-f]{32}", made["id"]) and re.fullmatch("[0-9a-f]{64}", made["secret"]), "the stand-in did not make a key")
    expect(call("DELETE", f"/v1/keys/{made['id']}", both, {"Origin": base})[0] == 403, "the stand-in revoked without the CSRF token")
    for _ in range(KEY_WRITES_BURST - 1):
        expect(call("POST", "/v1/keys", both, good, form)[0] == 200, "the stand-in refused a write inside its limit")
    expect(call("POST", "/v1/keys", both, good, form)[0] == 429, "the stand-in did not enforce the key-management limit")
    expect(call("DELETE", f"/v1/keys/{made['id']}", both, good)[0] == 429, "the stand-in did not enforce the limit on revocation")
    expect(call("GET", "/v1/keys", both)[0] == 200, "the stand-in refused to list keys at its limit")
    state = json.loads(fixture.read_text())
    state["keys"].pop(MAKER)
    state["writes"].pop(MAKER)
    fixture.write_text(json.dumps(state))
    print("PASS: the exchange stand-in requires aal2, CSRF and origin for keys, and enforces the key-management limit")


class ArgvWatch(threading.Thread):
    def __init__(self, fixture):
        super().__init__(daemon=True)
        self.fixture, self.hit, self.done = fixture, False, threading.Event()

    def secrets(self):
        try:
            state = json.loads(self.fixture.read_text())
        except ValueError:
            return self.known
        found = {SECRET}
        found.update(p["password"] for p in state["identities"].values())
        found.update(k["secret"] for held in state.get("keys", {}).values() for k in held)
        self.known = found
        return found

    def run(self):
        self.known = {SECRET}
        while not self.done.is_set():
            needles = [n.encode() for n in self.secrets()]
            for pid in (d for d in os.listdir("/proc") if d.isdigit()):
                try:
                    cmdline = Path(f"/proc/{pid}/cmdline").read_bytes()
                except OSError:
                    continue
                if any(n in cmdline for n in needles):
                    self.hit = True
            time.sleep(0.005)

    def __enter__(self):
        self.start()
        return self

    def __exit__(self, *args):
        self.done.set()
        self.join()


def read_key_file(path):
    mode = stat.S_IMODE(path.stat().st_mode)
    held = json.loads(path.read_text())
    expect(mode == 0o600 and path.stat().st_uid == os.getuid(), "the key file is not private")
    expect(set(held) == {"account", "id", "scope", "secret"}, "the key file does not have the fbx_ccxt.keyfile fields")
    expect(held["account"] == NO_ACCOUNT and held["scope"] == "trade", "the key file has the wrong account or scope")
    expect(re.fullmatch("[0-9a-f]{32}", held["id"]) and re.fullmatch("[0-9a-f]{64}", held["secret"]), "the key file has an id or secret of the wrong form")
    return held


def keys(op, env, out, fixture):
    def state():
        return json.loads(fixture.read_text())

    def run(*args):
        with ArgvWatch(fixture) as watch:
            r = op.run("house-account", *args, env=env)
        expect(not watch.hit, "a password, TOTP secret or key secret reached a process argument")
        now = state()
        hidden = [p["password"] for p in now["identities"].values()] + [SECRET] + [k["secret"] for held in now.get("keys", {}).values() for k in held]
        hidden += [email(n) for n in IDENTITIES]
        expect(not any(h in r.stdout + r.stderr for h in hidden), "a password, TOTP secret, key secret or address reached output")
        return r

    def active(account):
        return [k for k in state().get("keys", {}).get(account, []) if k["state"] == "active"]

    def calls():
        return len(state().get("log", [])), json.dumps(state().get("writes", {}))

    mom, low = out / "resumed", out / "lower"
    base = ("house-momentum", "--key", "--credentials", str(mom))
    target = out / "momentum-key.json"

    before, ssh = calls(), op.ssh_log.read_text()
    r = run(*base, "--key-out", str(target))
    expect(r.returncode == 0 and "dry run" in r.stdout and not target.exists() and calls() == before and op.ssh_log.read_text() == ssh,
           "the key dry run reached the host or the exchange, or wrote a file")
    r = run(*base, "--key-out", str(target), "--replace-key")
    expect(r.returncode == 0 and "dry run" in r.stdout and not target.exists() and calls() == before and op.ssh_log.read_text() == ssh,
           "the replace-key dry run reached the host or the exchange, or wrote a file")
    for args in [("house-momentum", "--key", "--key-out", str(target), "--apply"),
                 ("house-momentum", "--key", "--credentials", str(mom), "--apply"),
                 ("house-momentum", "--key-out", str(target), "--credentials", str(mom), "--apply"),
                 ("house-momentum", "--replace-key", "--apply"),
                 (*base, "--key-out", str(target), "--out", str(out / "both"), "--apply"),
                 (*base, "--key-out", str(target), "--unmark", "--apply")]:
        r = run(*args)
        expect(r.returncode != 0 and "usage" in r.stderr and calls() == before and not target.exists(), f"a malformed key command was accepted: {args}")
    r = run(*base, "--key-out", str(op.config / "public" / "key.json"), "--apply")
    expect(r.returncode != 0 and "700" in r.stderr and calls() == before, "a key directory that is not mode 700 was accepted")
    (out / "loose.json").write_text(mom.read_text())
    (out / "loose.json").chmod(0o644)
    r = run("house-momentum", "--key", "--credentials", str(out / "loose.json"), "--key-out", str(target), "--apply")
    expect(r.returncode != 0 and "600" in r.stderr and calls() == before and not target.exists(), "credentials that others can read were accepted")
    print("PASS: the key dry run changes nothing, and malformed commands, loose directories and loose credentials are refused")

    r = run("house-reverter", "--unmark", "--apply")
    expect(r.returncode == 0, "the fixture could not unmark the reverter")
    before = calls()
    r = run("house-reverter", "--key", "--credentials", str(low), "--key-out", str(out / "reverter-key.json"), "--apply")
    expect(r.returncode != 0 and "operator" in r.stderr and calls() == before and not (out / "reverter-key.json").exists(),
           "a key was made for an account that is not marked as an operator's")
    print("PASS: a key is refused for an unmarked account before any sign-in")

    fixed = state()
    fixed["no_aal2"] = True
    fixture.write_text(json.dumps(fixed))
    before = calls()[1]
    r = run(*base, "--key-out", str(target), "--apply")
    expect(r.returncode != 0 and "AAL2" in r.stderr and calls()[1] == before and not target.exists(), "a key was made below aal2")
    fixed = state()
    del fixed["no_aal2"]
    fixture.write_text(json.dumps(fixed))
    print("PASS: a key is refused when the session does not reach aal2")

    signed_out = state().get("signed_out", 0)
    r = run(*base, "--key-out", str(target), "--apply")
    held = read_key_file(target)
    made = active(HIGH)
    expect(r.returncode == 0 and len(made) == 1 and held["id"] == made[0]["id"] and held["secret"] == made[0]["secret"]
           and state()["writes"][HIGH] == ["POST"] and state()["signed_out"] == signed_out + 1,
           "one apply did not make exactly one trade key, write it, and sign out")
    original = target.read_text()
    r = run(*base, "--key-out", str(target), "--apply")
    expect(r.returncode != 0 and "exists" in r.stderr and target.read_text() == original and state()["writes"][HIGH] == ["POST"],
           "an existing key file was overwritten or a key was made for it")
    second = out / "momentum-second.json"
    signed_out = state()["signed_out"]
    r = run(*base, "--key-out", str(second), "--apply")
    expect(r.returncode != 0 and "--replace-key" in r.stderr and not second.exists() and len(active(HIGH)) == 1
           and state()["writes"][HIGH] == ["POST"] and state()["signed_out"] == signed_out + 1,
           "a second trade key was made without --replace-key, or the session was left signed in")
    print("PASS: one key made and saved in the fbx_ccxt key format, overwrite and a second key refused, session signed out, nothing secret shown")

    old = active(HIGH)[0]
    replaced = out / "momentum-replaced.json"
    r = run(*base, "--key-out", str(replaced), "--replace-key", "--apply")
    fresh = read_key_file(replaced)
    expect(r.returncode == 0 and state()["writes"][HIGH] == ["POST", "DELETE", "POST"] and len(active(HIGH)) == 1
           and active(HIGH)[0]["id"] == fresh["id"] != old["id"]
           and next(k for k in state()["keys"][HIGH] if k["id"] == old["id"])["state"] == "revoked",
           "--replace-key did not revoke the old key and then make one new key")
    print("PASS: --replace-key revokes the old key, then makes the new one")

    again = out / "momentum-third.json"
    r = run(*base, "--key-out", str(again), "--replace-key", "--apply")
    expect(r.returncode == 0 and len(state()["writes"][HIGH]) == KEY_WRITES_BURST, "the fixture did not reach the key-management limit")
    limited = out / "momentum-limited.json"
    kept = active(HIGH)
    r = run(*base, "--key-out", str(limited), "--replace-key", "--apply")
    expect(r.returncode != 0 and not limited.exists() and active(HIGH) == kept and len(state()["writes"][HIGH]) == KEY_WRITES_BURST,
           "a key file or key appeared beyond the key-management limit")
    print("PASS: the key-management limit stops a replacement and leaves no half-made file")

    sql(env, "identity", f"DELETE FROM leaderboard_profile a USING leaderboard_profile b WHERE a.account = b.account AND a.ctid > b.ctid; "
        f"ALTER TABLE leaderboard_profile ADD PRIMARY KEY (account)")
    combined = out / "fresh.json"
    fresh_key = out / "fresh-key.json"
    r = run("house-fresh", "--out", str(combined), "--key", "--key-out", str(fresh_key), "--apply")
    expect(r.returncode == 0, f"creating with --key exited {r.returncode}: {r.stderr[-300:]}")
    created = json.loads(combined.read_text())
    held = read_key_file(fresh_key)
    expect(r.returncode == 0 and created["account"] == FRESH and [k["id"] for k in active(FRESH)] == [held["id"]]
           and stat.S_IMODE(combined.stat().st_mode) == 0o600,
           "creating an account with --key did not save its credentials and one key")
    print("PASS: one command can create a house account and make its key")


def main():
    Op = runpy.run_path(str(ROOT / "check" / "pilot_ops_report_selftest.py"))["Op"]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        op = Op(root)
        op.config.chmod(0o755)
        out = root / "private"
        out.mkdir(mode=0o700)
        dry = out / "dry"
        r = op.run("house-account", "house-momentum", "--out", str(dry))
        expect(r.returncode == 0, f"house-account dry run exited {r.returncode}")
        for step in ("sign up", "verify", "TOTP", "write", "mark"):
            expect(step in r.stdout, f"dry run omitted {step}")
        r = op.run("house-account", "house-momentum", "--unmark")
        expect(r.returncode == 0 and "unmark" in r.stdout, "unmark did not preview its transaction")
        for name in ("ab", "a" * 25, "Upper", "name;id", email("house-maker"), "ééé"):
            r = op.run("house-account", name, "--out", str(dry), "--apply")
            expect(r.returncode != 0 and "name" in r.stderr, "an invalid name was accepted")
        r = op.run("house-account", "house-momentum", "--apply", "--out", str(op.config / "public"))
        expect(r.returncode != 0 and "700" in r.stderr, "a public output directory was accepted")
        expect(not dry.exists() and not op.ssh_log.read_text() and not op.docker_log.read_text(),
               "dry run or a refusal reached the host or wrote credentials")
        print("PASS: dry run and invalid names, addresses and output directories never reach the host")

        for script in ("pilot-invites-replace.sh", "pilot-smoke-cleanup.sh"):
            (op.deploy / script).write_bytes((AWS / script).read_bytes())
        invites = root / "invites"
        invites.mkdir()
        (invites / "invites").write_text(email("house-maker") + "\n" + email("house-partial") + "\n")
        fixture = root / "state.json"
        fixture.write_text(json.dumps({"identities": {"house-maker": identity("house-maker", "fixture-maker-password", verified=True),
                                                     "house-partial": identity("house-partial", "fixture-partial-password")},
                                      "resets": 0, "registrations": 0}))
        tool = op.bin / "docker"
        tool.write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} -I {shlex.quote(__file__)} --docker "$@"\n')
        bindir = Path(subprocess.check_output(["pg_config", "--bindir"], text=True).strip())
        data = root / "pgdata"
        env = {**os.environ, "PGHOST": str(root), "PGPORT": "5432", "PGUSER": "postgres",
               "FBX_INVITES_DIR": str(invites), "FAKE_HOUSE_STATE": str(fixture)}
        subprocess.run([bindir / "initdb", "-D", data, "-U", "postgres", "-A", "trust", "--no-locale"],
                       check=True, stdout=subprocess.DEVNULL)
        pg = [bindir / "pg_ctl", "-D", data]
        subprocess.run([*pg, "-l", root / "pg.log", "-o", f"-k {root} -c listen_addresses=''", "-w", "start"],
                       check=True, stdout=subprocess.DEVNULL)
        try:
            for db in ("identity", "kratos", "journal"):
                sql(env, "postgres", "CREATE DATABASE " + db)
            migrations = (ROOT / "crates" / "fbx-api" / "migrations").glob("V*__*.sql")
            for migration in sorted(migrations, key=lambda path: int(path.name[1:].split("__")[0])):
                sql(env, "identity", migration.read_text())
            sql(env, "kratos", "CREATE TABLE identities (id uuid, traits jsonb, created_at timestamptz)")
            sql(env, "journal", "CREATE TABLE journal (kind text, line text, seq bigint)")
            for name, (account, _) in IDENTITIES.items():
                if account == FRESH:
                    continue
                sql(env, "kratos", f"""INSERT INTO identities VALUES ('{uuid(name)}', '{{"email":"{email(name)}"}}', '{CREATED}')""")
                if account == PARTIAL:
                    continue
                sql(env, "identity", f"INSERT INTO account VALUES ('{uuid(name)}', decode('{account}', 'hex'), 'open')")
                sql(env, "journal", f"""INSERT INTO journal VALUES ('account_opened', '{{"account":"{account}","time":"{CREATED}"}}', 1)""")
                sql(env, "journal", f"""INSERT INTO journal VALUES ('faucet_credit', '{{"account":"{account}","time":"{CREATED}","body":{{"credits":[{{"asset":"USDT","amount":"1000000"}}]}}}}', 2)""")
            sql(env, "identity", f"INSERT INTO leaderboard_profile(account, operator) VALUES (decode('{MAKER}', 'hex'), true)")
            with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Public) as server:
                server.fixture, server.invites, server.pg_env = fixture, invites / "invites", env
                server.origin = f"http://127.0.0.1:{server.server_port}"
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    flows(op, {**env, "FBX_API_URL": server.origin}, out, fixture)
                    probe_stand_in(server.origin, fixture)
                    keys(op, {**env, "FBX_API_URL": server.origin}, out, fixture)
                finally:
                    server.shutdown()
                    thread.join()
            before = fixture.read_text(), (invites / "invites").read_text()
            for args in [(email("house-maker"),), ("--count", email("house-maker"))]:
                result = subprocess.run(["bash", str(op.deploy / "pilot-smoke-cleanup.sh"), *args],
                                        env={**env, "PATH": f"{op.bin}:{env['PATH']}"}, capture_output=True, check=False)
                expect(result.returncode != 0 and before == (fixture.read_text(), (invites / "invites").read_text()),
                       "smoke cleanup accepted an operator address")
            result = subprocess.run(["bash", str(op.deploy / "pilot-smoke-cleanup.sh"), "--sweep"],
                                    env={**env, "PATH": f"{op.bin}:{env['PATH']}"}, capture_output=True, check=False)
            expect(result.returncode == 0 and before == (fixture.read_text(), (invites / "invites").read_text()),
                   "smoke sweep touched operator identities or invites")
            print("PASS: smoke cleanup refuses operator addresses and sweep leaves them alone")
        finally:
            subprocess.run([*pg, "-m", "immediate", "-w", "stop"], check=True, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--docker"]:
        fake_docker(sys.argv[2:])
    else:
        main()
