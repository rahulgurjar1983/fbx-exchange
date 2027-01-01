import base64
import datetime
import hashlib
import hmac
import http.server
import json
import os
import re
import runpy
import shlex
import stat
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
MAKER = "80" + "0" * 28 + "01"
HIGH = "90" + "0" * 28 + "02"
LOW = "70" + "0" * 28 + "03"
PARTIAL = "a0" + "0" * 28 + "04"
IDENTITIES = {"house-maker": (MAKER, 1), "house-momentum": (HIGH, 2), "house-reverter": (LOW, 3), "house-partial": (PARTIAL, 4)}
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
                assert field in ("value", "via") and address[field] == value
                continue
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


class Public(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.answer("GET", {})

    def do_POST(self):
        self.answer("POST", json.loads(self.rfile.read(int(self.headers["Content-Length"]))))

    def answer(self, method, body):
        path, _, query = self.path.partition("?")
        state = json.loads(self.server.fixture.read_text())
        people = state["identities"]
        cookies = self.headers.get("Cookie", "")
        session = next((n for n in people if f"session={n}" in cookies), None)
        cookie = None
        if method == "GET" and path.endswith("/browser"):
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
            status, out = 200, {"account": account, "guest": False}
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
                if path.endswith("/settings"):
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
                sql(env, "kratos", f"""INSERT INTO identities VALUES ('{uuid(name)}', '{{"email":"{email(name)}"}}', '{CREATED}')""")
                if account == PARTIAL:
                    continue
                sql(env, "identity", f"INSERT INTO account VALUES ('{uuid(name)}', decode('{account}', 'hex'), 'open')")
                sql(env, "journal", f"""INSERT INTO journal VALUES ('account_opened', '{{"account":"{account}","time":"{CREATED}"}}', 1)""")
                sql(env, "journal", f"""INSERT INTO journal VALUES ('faucet_credit', '{{"account":"{account}","time":"{CREATED}","body":{{"credits":[{{"asset":"USDT","amount":"1000000"}}]}}}}', 2)""")
            sql(env, "identity", f"INSERT INTO leaderboard_profile(account, operator) VALUES (decode('{MAKER}', 'hex'), true)")
            with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Public) as server:
                server.fixture, server.invites, server.pg_env = fixture, invites / "invites", env
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    flows(op, {**env, "FBX_API_URL": f"http://127.0.0.1:{server.server_port}"}, out, fixture)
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
