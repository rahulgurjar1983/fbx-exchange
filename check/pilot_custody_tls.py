import datetime
import hashlib
import http.server
import json
import os
import secrets
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CERT_CA = ROOT / "deploy" / "pilot-cert" / "cert-ca.sh"
GATE = ROOT / "check" / "cert_artifacts_absent.py"
FIXTURES = ROOT / "check" / "fixtures"
CHRONYC = FIXTURES / "trusted-chronyc"
PG_IMAGE = "postgres:17.6@sha256:00bc86618629af00d2937fdc5a5d63db3ff8450acf52f0636ec813c7f4902929"
START_BOUND_S = 90
TLS_BOUND_S = 10
SETTINGS = {"FBX_CUSTODY_CA": "custody-ca.pem", "FBX_OPERATOR_CA": "operator-ca.pem", "FBX_INTERNAL_CERT": "internal.pem",
            "FBX_INTERNAL_KEY": "internal.key"}
results = []
cleanups = []


def undo_all():
    while cleanups:
        undo = cleanups.pop()
        try:
            undo()
        except (OSError, subprocess.SubprocessError) as e:
            print(f"clean-up: {e}", flush=True)


def fail(message):
    print(f"FAIL: {message}", flush=True)
    undo_all()
    sys.exit(1)


def check(number, name, problems):
    results.append((number, name, problems))


def run(args, env=None, check_rc=True, timeout=300, stdin=None):
    r = subprocess.run(args, env=env, capture_output=True, text=True, timeout=timeout, check=False, input=stdin)
    if check_rc and r.returncode != 0:
        fail(f"{' '.join(map(str, args))[:160]} exited {r.returncode}: {(r.stdout + r.stderr)[-800:]}")
    return r


def need(name):
    value = os.environ.get(name)
    if not value:
        fail(f"{name} is required: run `env=$(check/test_env.sh) && eval \"$env\"` first")
    return value


def exchange_binary():
    r = run(["cargo", "build", "--locked", "-p", "fbx-api", "--bin", "fbx-exchange", "--message-format=json-render-diagnostics"],
            timeout=3600)
    found = []
    for line in r.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get("reason") == "compiler-artifact" and message.get("target", {}).get("name") == "fbx-exchange" \
                and message.get("executable"):
            found.append(message["executable"])
    if len(found) != 1 or not os.access(found[0], os.X_OK):
        fail(f"cargo build named {found}, not one fbx-exchange executable")
    return found[0]


def spki_of_cert(path):
    pub = run(["openssl", "x509", "-in", str(path), "-noout", "-pubkey"]).stdout
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=pub.encode(), capture_output=True, check=True).stdout
    return hashlib.sha256(der).hexdigest()


class Ca:
    def __init__(self, base, name):
        self.config = base / name
        self.config.mkdir(mode=0o700)
        self.out = base / f"{name}-files"
        self.out.mkdir(mode=0o700)
        self.said = []
        self.env = {**os.environ, "FBX_PILOT_CONFIG": str(self.config)}

    def call(self, *args, ok=True):
        r = run([str(CERT_CA), *map(str, args)], env=self.env, check_rc=ok)
        self.said.append(r.stdout + r.stderr)
        return r

    def leaf(self, role, name):
        key, csr, pem = self.out / f"{name}.key", self.out / f"{name}.csr", self.out / f"{name}.pem"
        run(["openssl", "genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256", "-out", str(key)])
        os.chmod(key, 0o400)
        run(["openssl", "req", "-new", "-key", str(key), "-subj", f"/CN={name}", "-out", str(csr)])
        r = self.call("sign", role, csr, pem)
        printed = [line.split()[2] for line in r.stdout.splitlines() if line.startswith(f"spki_sha256 {role} ")]
        return {"key": key, "csr": csr, "pem": pem, "printed": printed[0] if len(printed) == 1 else None,
                "spki": spki_of_cert(pem) if pem.exists() else None}

    def ca(self, role):
        out = self.out / f"{role}-ca.pem"
        self.call("ca", role, out)
        return out


def psql(base_url, sql, check_rc=True):
    r = run(["docker", "run", "--rm", "--network", "host", PG_IMAGE, "psql", base_url, "-v", "ON_ERROR_STOP=1", "-q", "-c", sql],
            timeout=120, check_rc=check_rc)
    if r.returncode != 0:
        print(f"clean-up: {sql} exited {r.returncode}: {r.stderr.strip()[-200:]}", flush=True)


class Feed(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        now = datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
        body = json.dumps({"bids": [["75855.41", "0.00473048", 1]], "asks": [["75898.27", "0.00411766", 1]],
                           "sequence": 30031965025, "auction_mode": False, "auction": None, "time": now}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


def feed(work):
    key, cert = work / "feed.key", work / "feed.pem"
    run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(key),
         "-out", str(cert), "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"])
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Feed)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    cleanups.append(server.shutdown)
    return f"https://localhost:{server.server_address[1]}/products/BTC-USDT/book?level=1", cert


class Exchange:
    def __init__(self, exe, work, name, feed_url, feed_ca, tls):
        self.exe, self.name, self.tls = exe, name, tls
        base = need("FBX_TEST_DATABASE_URL")
        self.base = base
        tag = secrets.token_hex(6)
        self.journal_db, self.keys_db, self.role = f"fbx_tls_journal_{tag}", f"fbx_tls_keys_{tag}", f"fbx_tls_writer_{tag}"
        prefix = base.rsplit("/", 1)[0]
        scheme, rest = base.split("://", 1)
        host = rest.split("@", 1)[1].rsplit("/", 1)[0]
        password = secrets.token_hex(16)
        cleanups.append(lambda: psql(base, f"DROP ROLE IF EXISTS {self.role}", check_rc=False))
        for db in (self.journal_db, self.keys_db):
            psql(base, f"CREATE DATABASE {db}")
            cleanups.append(lambda db=db: psql(base, f"DROP DATABASE IF EXISTS {db} WITH (FORCE)", check_rc=False))
        self.dir = work / name
        self.dir.mkdir(mode=0o700)
        (self.dir / "writer_password").write_text(password)
        (self.dir / "master.key").write_text("ab" * 32)
        s3 = {"FBX_S3_PATH_STYLE": "1", "AWS_ENDPOINT_URL": need("FBX_TEST_S3_ENDPOINT"), "AWS_ACCESS_KEY_ID": need("FBX_TEST_S3_ACCESS_KEY"),
              "AWS_SECRET_ACCESS_KEY": need("FBX_TEST_S3_SECRET_KEY"), "AWS_REGION": "us-east-1", "PATH": "/usr/bin:/bin"}
        bucket = f"fbx-tls-{tag}"
        run([exe, "install"], env={**s3, "FBX_ADMIN_URL": f"{prefix}/{self.journal_db}", "FBX_WRITER_ROLE": self.role,
                                   "FBX_WRITER_PASSWORD_FILE": str(self.dir / "writer_password"), "FBX_BUCKET": bucket,
                                   "FBX_RETENTION_DAYS": "1", "FBX_ENVIRONMENT": "certification"}, timeout=120)
        self.env = {**s3, "FBX_JOURNAL_URL": f"{scheme}://{self.role}:{password}@{host}/{self.journal_db}",
                    "FBX_KEYS_URL": f"{prefix}/{self.keys_db}", "FBX_MASTER_KEY_FILE": str(self.dir / "master.key"),
                    "FBX_BUCKET": bucket, "FBX_ENVIRONMENT": "certification", "FBX_RETENTION_DAYS": "1", "FBX_ARCHIVE_EXPIRY_DAYS": "2",
                    "FBX_LISTEN": "127.0.0.1:0",
                    "FBX_SEAL_INTERVAL_MS": "1000", "FBX_BACKUP_POSITION": "primary", "FBX_FEED_URL": feed_url,
                    "FBX_FEED_CA": str(feed_ca), "FBX_CHRONYC": str(CHRONYC),
                    "FBX_CUSTODY_LISTEN": "127.0.0.1:0", "FBX_OPERATOR_LISTEN": "127.0.0.1:0",
                    "FBX_CUSTODY_LEAF_KEYS": tls["custody_keys"], "FBX_OPERATOR_LEAF_KEYS": tls["operator_keys"]}
        for setting, file in SETTINGS.items():
            self.env[setting] = str(tls["dir"] / file)
        self.proc = None

    def start(self, env=None):
        proc = subprocess.Popen([self.exe], env=env or self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        lines, errors = [], []
        threading.Thread(target=lambda: lines.extend(iter(proc.stdout.readline, "")), daemon=True).start()
        threading.Thread(target=lambda: errors.extend(iter(proc.stderr.readline, "")), daemon=True).start()
        cleanups.append(lambda: proc.poll() is None and (proc.kill(), proc.wait()))
        return proc, lines, errors

    def serve(self):
        self.proc, self.lines, self.errors = self.start()
        deadline = time.monotonic() + START_BOUND_S
        while time.monotonic() < deadline:
            ports = {}
            for line in list(self.lines):
                words = line.split()
                if len(words) == 3 and words[0] == "listening":
                    ports[words[1]] = int(words[2].rsplit(":", 1)[1])
            if {"FBX_CUSTODY_LISTEN", "FBX_OPERATOR_LISTEN"} <= set(ports):
                self.custody, self.operator = ports["FBX_CUSTODY_LISTEN"], ports["FBX_OPERATOR_LISTEN"]
                return
            if self.proc.poll() is not None:
                fail(f"the {self.name} exchange exited {self.proc.returncode}: {''.join(self.errors)[-800:]}")
            time.sleep(0.2)
        fail(f"the {self.name} exchange did not print both listening lines in {START_BOUND_S} s: {''.join(self.errors)[-800:]}")

    def journal(self, leaf, required=True):
        deadline = time.monotonic() + START_BOUND_S
        answer = None
        while time.monotonic() < deadline:
            answer = ask(self.custody, self.tls["server_ca"], leaf)
            if answer[0] == 200:
                return json.loads(answer[2])
            if not required and refused(answer) and "ALERT" in str(answer[2]).upper():
                return None
            time.sleep(0.5)
        if not required:
            return None
        fail(f"the {self.name} exchange's custody listener did not answer GET /internal/v1/journal with 200 in {START_BOUND_S} s: {answer}")


def ask(port, server_ca, leaf, path="/internal/v1/journal", host="127.0.0.1"):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.minimum_version = ssl.TLSVersion.TLSv1_3
    context.load_verify_locations(server_ca)
    if leaf is not None:
        context.load_cert_chain(leaf["pem"], leaf["key"])
    try:
        with socket.create_connection((host, port), timeout=TLS_BOUND_S) as raw:
            with context.wrap_socket(raw, server_hostname="127.0.0.1") as tls:
                tls.sendall(f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n".encode())
                data = b""
                while True:
                    chunk = tls.recv(65536)
                    if not chunk:
                        break
                    data += chunk
                version = tls.version()
    except (ssl.SSLError, ConnectionError, OSError) as e:
        return ("refused", type(e).__name__, str(e)[:120])
    if not data.startswith(b"HTTP/1.1 "):
        return ("refused", "no answer", data[:80].decode(errors="replace"))
    head, _, body = data.partition(b"\r\n\r\n")
    status = int(head.split()[1])
    if b"transfer-encoding: chunked" in head.lower():
        out, rest = b"", body
        while rest:
            size, _, rest = rest.partition(b"\r\n")
            n = int(size, 16)
            if n == 0:
                break
            out, rest = out + rest[:n], rest[n + 2:]
        body = out
    return (status, version, body.decode())


def tls_dir(ca, work, name, server, custody_keys, operator_keys):
    d = work / name
    d.mkdir(mode=0o700)
    for role, file in (("custody", "custody-ca.pem"), ("operator", "operator-ca.pem")):
        shutil.copy(ca.ca(role), d / file)
    shutil.copy(server["pem"], d / "internal.pem")
    shutil.copy(server["key"], d / "internal.key")
    for file in d.iterdir():
        os.chmod(file, 0o400)
    return {"dir": d, "server_ca": ca.ca("server"), "custody_keys": custody_keys, "operator_keys": operator_keys}


def refused(answer):
    return answer[0] == "refused"


def gate(inventory, settings, descriptors, journal):
    r = run([sys.executable, "-I", str(GATE), "--inventory", str(inventory), "--settings", str(settings), "--descriptors", str(descriptors),
             "--journal", str(journal)], check_rc=False)
    return r.returncode, r.stdout + r.stderr


def main():
    for tool in ("cargo", "docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    for name in ("FBX_TEST_DATABASE_URL", "FBX_TEST_S3_ENDPOINT", "FBX_TEST_S3_ACCESS_KEY", "FBX_TEST_S3_SECRET_KEY"):
        need(name)
    for path in (CERT_CA, GATE):
        if not path.is_file():
            fail(f"{path.relative_to(ROOT)} is missing")
    exe = exchange_binary()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        os.chmod(work, 0o700)
        cert = Ca(work, "cert-ca")
        cert.call("init")
        server = cert.leaf("server", "internal")
        custody = cert.leaf("custody", "custody-client")
        operator = cert.leaf("operator", "operator-client")
        unlisted = cert.leaf("custody", "custody-unlisted")
        feed_url, feed_ca = feed(work)
        tls = tls_dir(cert, work, "cert-tls", server, custody["printed"] or custody["spki"], operator["printed"] or operator["spki"])
        a = Exchange(exe, work, "cert-phase", feed_url, feed_ca, tls)
        a.serve()
        launch = a.journal(custody)

        c1 = []
        answer = ask(a.custody, tls["server_ca"], custody)
        if answer[0] != 200 or answer[1] != "TLSv1.3":
            c1.append(f"the custody leaf got {answer[:2]} on the custody listener, not 200 over TLSv1.3")
        answer = ask(a.operator, tls["server_ca"], operator, path="/internal/v1/journal")
        if refused(answer):
            c1.append(f"the operator leaf was refused on the operator listener: {answer}")
        check("C.1", "openssl_leaves_reach_the_custody_listener", c1)

        c2 = []
        for leaf, port, what in ((custody, a.operator, "the custody leaf on the operator listener"),
                                 (operator, a.custody, "the operator leaf on the custody listener"),
                                 (None, a.custody, "no client certificate on the custody listener"),
                                 (None, a.operator, "no client certificate on the operator listener"),
                                 (server, a.custody, "the server's own leaf on the custody listener")):
            answer = ask(port, tls["server_ca"], leaf)
            if not refused(answer):
                c2.append(f"{what} got {answer[:2]}, not refused")
        for leaf, other, what in ((operator, "custody-ca.pem", "the operator leaf"), (custody, "operator-ca.pem", "the custody leaf")):
            crossed = run(["openssl", "verify", "-x509_strict", "-purpose", "sslclient", "-CAfile", str(tls["dir"] / other), str(leaf["pem"])], check_rc=False)
            if crossed.returncode == 0:
                c2.append(f"{what} verifies against {other}, so one CA signs both client roles")
        if spki_of_cert(tls["dir"] / "custody-ca.pem") == spki_of_cert(tls["dir"] / "operator-ca.pem"):
            c2.append("the custody and operator CAs share a key")
        check("C.2", "each_leaf_is_refused_on_the_other_listener", c2)

        c3 = []
        for leaf, role in ((server, "server"), (custody, "custody"), (operator, "operator"), (unlisted, "custody")):
            if leaf["printed"] is None or leaf["printed"] != leaf["spki"]:
                c3.append(f"cert-ca.sh printed {leaf['printed']} for the {role} leaf {leaf['pem'].name}, not its SPKI SHA-256 {leaf['spki']}")
        answer = ask(a.custody, tls["server_ca"], unlisted)
        if not refused(answer):
            c3.append(f"a custody leaf of the custody CA not in FBX_CUSTODY_LEAF_KEYS got {answer[:2]}, not refused")
        if ask(a.custody, tls["server_ca"], custody)[0] != 200:
            c3.append("the listed custody leaf was refused after the unlisted one")
        check("C.3", "an_unlisted_leaf_of_the_right_ca_is_refused", c3)

        c4 = []
        for file in [*tls["dir"].iterdir(), custody["pem"], operator["pem"], server["pem"], unlisted["pem"]]:
            if os.stat(file).st_mode & 0o777 != 0o400:
                c4.append(f"{file.name} is {oct(os.stat(file).st_mode & 0o777)}, not 0400 as cert-ca.sh writes it")
        for setting, file in SETTINGS.items():
            loose = work / f"loose-{setting.lower()}"
            shutil.copytree(tls["dir"], loose)
            os.chmod(loose / file, 0o440)
            env = {**a.env, **{s: str(loose / f) for s, f in SETTINGS.items()}}
            proc, lines, errors = a.start(env)
            try:
                rc = proc.wait(timeout=START_BOUND_S)
            except subprocess.TimeoutExpired:
                proc.kill()
                rc = None
            time.sleep(0.2)
            said = "".join(errors)
            if rc in (None, 0) or setting not in said or "owner-only" not in said:
                c4.append(f"the exchange with {setting} at 0440 exited {rc} saying {said[-200:]!r}, not an error naming {setting} as not owner-only")
            if any(line.startswith("listening FBX_CUSTODY_LISTEN") for line in lines):
                c4.append(f"the exchange with {setting} at 0440 opened the custody listener")
        check("C.4", "a_group_readable_ca_or_key_stops_the_exchange", c4)

        c6 = []
        again = cert.call("sign", "operator", custody["csr"], work / "reused.pem", ok=False)
        if again.returncode == 0 or (work / "reused.pem").exists() or "refused" not in again.stderr:
            c6.append(f"cert-ca.sh signed a CSR whose key the custody leaf has (exit {again.returncode})")
        run(["openssl", "req", "-new", "-key", str(cert.config / "pilot-cert-ca" / "custody-ca.key"), "-subj", "/CN=ca-key", "-out", str(work / "ca-key.csr")])
        own = cert.call("sign", "custody", work / "ca-key.csr", work / "ca-key.pem", ok=False)
        if own.returncode == 0 or (work / "ca-key.pem").exists():
            c6.append(f"cert-ca.sh signed a CSR with the custody CA's own key (exit {own.returncode})")
        if cert.call("init", ok=False).returncode == 0:
            c6.append("cert-ca.sh init ran again over an existing CA")
        directory = cert.config / "pilot-cert-ca"
        if os.stat(directory).st_mode & 0o777 != 0o700:
            c6.append(f"the CA directory is {oct(os.stat(directory).st_mode & 0o777)}, not 0700")
        secrets_seen = []
        for key in directory.glob("*.key"):
            if os.stat(key).st_mode & 0o777 != 0o600:
                c6.append(f"{key.name} is {oct(os.stat(key).st_mode & 0o777)}, not 0600")
            secrets_seen += [line for line in key.read_text().splitlines() if line and not line.startswith("-----")]
        for leaf in (server, custody, operator, unlisted):
            secrets_seen += [line for line in leaf["key"].read_text().splitlines() if line and not line.startswith("-----")]
        said = "".join(cert.said)
        if "PRIVATE KEY" in said or any(line in said for line in secrets_seen):
            c6.append("cert-ca.sh printed a private key")
        check("C.6", "cert_ca_refuses_a_reused_key_and_prints_no_private_key", c6)

        fresh = Ca(work, "fresh-ca")
        fresh.call("init")
        fresh_server = fresh.leaf("server", "fresh-internal")
        fresh_custody = fresh.leaf("custody", "fresh-custody")
        fresh_operator = fresh.leaf("operator", "fresh-operator")
        fresh_tls = tls_dir(fresh, work, "fresh-tls", fresh_server, f"{fresh_custody['spki']},{custody['spki']}", fresh_operator["spki"])
        b = Exchange(exe, work, "fresh", feed_url, feed_ca, fresh_tls)
        b.serve()
        fresh_launch = b.journal(fresh_custody, required=False)
        c7 = [] if fresh_launch is not None else ["the fresh exchange refused its own fresh custody leaf"]
        for leaf, what in ((custody, "the cert-phase custody leaf"), (unlisted, "the cert-phase unlisted leaf")):
            answer = ask(b.custody, fresh_tls["server_ca"], leaf)
            if not refused(answer):
                c7.append(f"{what}, its key listed, got {answer[:2]} from an exchange given a fresh custody CA")
        if spki_of_cert(fresh_tls["dir"] / "custody-ca.pem") == spki_of_cert(tls["dir"] / "custody-ca.pem"):
            c7.append("the fresh exchange's custody CA is the cert-phase one")
        check("C.7", "an_exchange_with_another_custody_ca_refuses_the_cert_phase_leaf", c7)

        c8 = []
        inventory = work / "cert-artifacts.json"
        cert.call("inventory", inventory)
        listed = json.loads(inventory.read_text())
        wallet = json.loads((FIXTURES / "pilot_cert_wallet_descriptors.json").read_text())
        listed["launch"] = [launch["launch"]]
        listed["descriptor_checksums"] = [d["desc"].rsplit("#", 1)[1] for d in wallet["descriptors"]]
        inventory.write_text(json.dumps(listed))
        for leaf in (server, custody, operator, unlisted):
            if leaf["spki"] not in listed["spki_sha256"]:
                c8.append(f"the inventory lacks the {leaf['pem'].name} leaf's key")
        mainnet = work / "mainnet"
        mainnet.mkdir()
        renamed = {}
        for source, new in ((tls["dir"] / "custody-ca.pem", "trust-a.pem"), (tls["dir"] / "operator-ca.pem", "trust-b.pem"),
                            (tls["server_ca"], "trust-c.pem"), (server["pem"], "service.pem"), (server["key"], "service.key"),
                            (custody["pem"], "client.pem")):
            shutil.copy(source, mainnet / new)
            text = (mainnet / new).read_bytes()
            if any(v.encode() in text or v in new for v in listed["spki_sha256"]):
                c8.append(f"the renamed {new} holds a listed digest as text, so it would not prove a computed match")
            renamed[new] = mainnet / new
        fresh_settings = work / "fresh.env"
        fresh_settings.write_text("".join(f"{s}={fresh_tls['dir'] / f}\n" for s, f in SETTINGS.items())
                                  + f"FBX_CUSTODY_LEAF_KEYS={fresh_custody['spki']}\nFBX_OPERATOR_LEAF_KEYS={fresh_operator['spki']}\n"
                                  + f"FBX_CUSTODY_CERT={fresh_custody['pem']}\nFBX_CUSTODY_KEY={fresh_custody['key']}\n")
        journal_cert, journal_fresh = work / "journal-cert.json", work / "journal-fresh.json"
        journal_cert.write_text(json.dumps(launch))
        journal_fresh.write_text(json.dumps(fresh_launch or {}))
        if fresh_launch is None:
            c8.append("no fresh journal answer to compare")
        cert_wallet, fresh_wallet = FIXTURES / "pilot_cert_wallet_descriptors.json", FIXTURES / "pilot_fresh_wallet_descriptors.json"
        rc, said = gate(inventory, fresh_settings, fresh_wallet, journal_fresh)
        if rc != 0 or not said.startswith("PASS"):
            c8.append(f"fresh settings, a fresh wallet and a fresh journal were refused (exit {rc}): {said[-300:]}")
        cases = []
        for setting, name in (("FBX_CUSTODY_CA", "trust-a.pem"), ("FBX_OPERATOR_CA", "trust-b.pem"), ("FBX_CUSTODY_CA", "trust-c.pem"),
                              ("FBX_INTERNAL_CERT", "service.pem"), ("FBX_INTERNAL_KEY", "service.key"), ("FBX_CUSTODY_CERT", "client.pem")):
            body = fresh_settings.read_text().splitlines()
            body = [line for line in body if not line.startswith(f"{setting}=")] + [f"{setting}={renamed[name]}"]
            path = work / f"settings-{name}.env"
            path.write_text("\n".join(body) + "\n")
            cases.append((f"{setting} naming the cert-phase {name}", path, fresh_wallet, journal_fresh))
        listed_key = work / "settings-leaf-keys.env"
        listed_key.write_text(fresh_settings.read_text().replace(f"FBX_CUSTODY_LEAF_KEYS={fresh_custody['spki']}",
                                                                 f"FBX_CUSTODY_LEAF_KEYS={fresh_custody['spki']},{custody['spki']}"))
        cases.append(("FBX_CUSTODY_LEAF_KEYS listing the cert-phase custody leaf", listed_key, fresh_wallet, journal_fresh))
        cases.append(("a wallet holding the cert-phase public descriptors", fresh_settings, cert_wallet, journal_fresh))
        cases.append(("a journal answering the cert-phase launch hash", fresh_settings, fresh_wallet, journal_cert))
        for what, settings, descriptors, journal in cases:
            rc, said = gate(inventory, settings, descriptors, journal)
            if rc != 1 or "FAIL cert_artifacts_absent: " not in said or "unknown:" in said:
                c8.append(f"{what} was not refused as a listed value (exit {rc}): {said[-200:]}")
        check("C.8", "cert_artifacts_absent_refuses_each_listed_value", c8)

        undo_all()
    failed = 0
    for number, name, problems in sorted(results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
