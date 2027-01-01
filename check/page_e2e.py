import email.utils
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "check" / "page_e2e"))
import clients
FILES = ["-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(ROOT / "deploy" / "compose.identity.yaml"),
         "-f", str(ROOT / "check" / "smoke.compose.yaml"), "-f", str(ROOT / "check" / "page_e2e.compose.yaml")]
FUNDS_FILES = [*FILES, "-f", str(ROOT / "check" / "page_e2e.funds.compose.yaml")]
MAINNET_FILES = [*FILES, "-f", str(ROOT / "check" / "page_e2e.mainnet.compose.yaml")]
MAINNET_SEAL_INTERVAL_MS = "5000"
MAINNET_HOURS_BACK = 29
MAINNET_BUCKET = "backup"
FUNDS_LIMIT_SATS = "50000"
FUNDS_MINIMUM_SATS = "10000"
FUNDS_CHANGED_DAY_SATS = "40000"
FUNDS_WITHDRAW_DAY_SATS = "10000000"
FUNDS_SMALL_DAY_SATS = "30000"
FUNDS_WIDE_SATS = "100000000"
FUNDS_RAILS = [{"minimum": FUNDS_MINIMUM_SATS, "rail": "BTC/bitcoin-regtest", "token": None},
               {"minimum": FUNDS_MINIMUM_SATS, "rail": "BTC/bitcoin-testnet4", "token": None},
               {"minimum": "1000000", "rail": "USDT/ethereum-sepolia", "token": "0x5fbdb2315678afecb367f032d93f642f64180aa3"}]
LIMITS_CHANGED_TAG = b"fbx-limits-changed-v1"
INVITE_FILES = [*FILES, "-f", str(ROOT / "deploy" / "compose.invites.yaml"), "-f", str(ROOT / "check" / "page_e2e.invites.compose.yaml")]
OPEN_FILES = [*FILES, "-f", str(ROOT / "check" / "page_e2e.open.compose.yaml")]
PILOT_SEAL_INTERVAL_MS = "500"


def fail(message):
    sys.exit(f"FAIL: {message}")


def retry_env():
    text = (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text()
    try:
        tries, wait = clients.tries(text), clients.budget_seconds(text, "RETRY_AFTER")
    except ValueError as e:
        fail(str(e))
    return ["-e", f"FBX_RETRY_TRIES={tries}", "-e", f"FBX_RETRY_AFTER_S={wait:g}"]


def compose(project, env, *args, check=True, timeout=600, capture=True, files=FILES, stdin=None):
    return subprocess.run(["docker", "compose", "-p", project, *files, *args], env=env, capture_output=capture,
                          text=True, check=check, timeout=timeout, input=stdin)


def private(path, text):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(text)


def openssl(*args):
    r = subprocess.run(["openssl", *args], capture_output=True, text=True, timeout=60)
    if r.returncode != 0:
        fail(f"openssl {args[0]} failed: {r.stderr[-1000:]}")


def feed_certificates(fixture):
    ca_key, ca, csr, key, cert = (fixture / n for n in ("ca.key", "ca.pem", "feed.csr", "key.pem", "cert.pem"))
    ext = fixture / "feed.ext"
    ext.write_text("subjectAltName=DNS:page-feed\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n")
    openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(ca_key),
            "-out", str(ca), "-days", "2", "-subj", "/CN=fbx page check feed CA",
            "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
    openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(key),
            "-out", str(csr), "-subj", "/CN=page-feed")
    openssl("x509", "-req", "-in", str(csr), "-CA", str(ca), "-CAkey", str(ca_key), "-CAcreateserial",
            "-out", str(cert), "-days", "2", "-extfile", str(ext))
    for path in (ca, key, cert):
        os.chmod(path, 0o600)


STORES = {"postgres": "/var/lib/postgresql/data", "minio": "/data"}


def stores_in_memory(project, env, files=FILES):
    for service, path in STORES.items():
        r = compose(project, env, "exec", "-T", service, "cat", "/proc/mounts", check=False, timeout=60, files=files)
        if r.returncode != 0:
            fail(f"the {service} container's mounts could not be read: {r.stderr[-1000:]}")
        kinds = [fields[2] for fields in (line.split() for line in r.stdout.splitlines())
                 if len(fields) > 2 and fields[1] == path]
        if kinds != ["tmpfs"]:
            fail(f"the page check's {service} keeps {path} on {kinds or 'no mount'}, not a tmpfs (plan 1zd)")
    print("PASS: the page check's journal database and MinIO keep their data in memory (tmpfs)", flush=True)


def operator_key(key):
    openssl("genpkey", "-algorithm", "ed25519", "-out", str(key))
    der = subprocess.run(["openssl", "pkey", "-in", str(key), "-pubout", "-outform", "DER"], capture_output=True,
                         timeout=60, check=True).stdout
    return der[-32:].hex()


def operator_signature(key, message):
    with tempfile.TemporaryDirectory() as d:
        (Path(d) / "message").write_bytes(message)
        openssl("pkeyutl", "-sign", "-rawin", "-inkey", str(key), "-in", str(Path(d) / "message"), "-out", str(Path(d) / "signature"))
        return (Path(d) / "signature").read_bytes().hex()


def limits_change(funds, body, keys, name, nonce, btc):
    limits = json.loads(json.dumps(body["limits"]))
    limits["BTC"].update(btc)
    unsigned = {"limits": limits, "markets": body["markets"], "nonce": f"{nonce:032x}"}
    message = LIMITS_CHANGED_TAG + json.dumps(unsigned, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()
    operators = sorted(({"operator": public, "signature": operator_signature(key, message)} for public, key in keys),
                       key=lambda s: s["operator"])
    private(funds / name, json.dumps({**unsigned, "operators": operators}))


def funds_terms(funds):
    unlimited = {"day": None, "exchange_day": None, "net": None}
    btc = {"day": FUNDS_LIMIT_SATS, "exchange_day": FUNDS_LIMIT_SATS, "net": FUNDS_LIMIT_SATS}
    body = {"limits": {"BTC": {"ceiling": "2100000000000000", **btc},
                       "ETH": {"ceiling": "1000000000000000000000000000", **unlimited},
                       "TRX": {"ceiling": "1000000000000000000", **unlimited},
                       "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"}},
            "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10000000000, "max_value": "1000000000000",
                                     "min_price": 1}},
            "operators": [],
            "rails": FUNDS_RAILS}
    keys = [(operator_key(funds / f"operator-{n}.pem"), funds / f"operator-{n}.pem") for n in (1, 2)]
    body["operators"] = sorted(public for public, _ in keys)
    private(funds / "terms.json", json.dumps(body))
    limits_change(funds, body, keys, "limits-change.json", 1, {"day": FUNDS_CHANGED_DAY_SATS})
    for nonce, day in ((2, FUNDS_WITHDRAW_DAY_SATS), (3, FUNDS_SMALL_DAY_SATS), (4, FUNDS_WITHDRAW_DAY_SATS)):
        limits_change(funds, body, keys, f"limits-change-{nonce}.json", nonce,
                      {"day": day, "exchange_day": FUNDS_WIDE_SATS, "net": FUNDS_WIDE_SATS})


def custody_certificates(funds):
    for ca in ("ca", "client-ca", "operator-ca", "verifier-ca"):
        openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(funds / f"{ca}.key"),
                "-out", str(funds / f"{ca}.pem"), "-days", "2", "-subj", f"/CN=fbx page check custody {ca}",
                "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
    for name, usage, names, ca in (("server", "serverAuth", "IP:127.0.0.1,DNS:localhost,DNS:exchange", "ca"),
                                   ("client", "clientAuth", "DNS:custody", "client-ca"),
                                   ("operator", "clientAuth", "DNS:operator", "operator-ca"),
                                   ("verifier", "clientAuth", "DNS:verifier", "verifier-ca")):
        (funds / f"{name}.ext").write_text(f"subjectAltName={names}\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage={usage}\n")
        openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(funds / f"{name}.key"),
                "-out", str(funds / f"{name}.csr"), "-subj", f"/CN={name}")
        openssl("x509", "-req", "-in", str(funds / f"{name}.csr"), "-CA", str(funds / f"{ca}.pem"), "-CAkey", str(funds / f"{ca}.key"),
                "-CAcreateserial", "-out", str(funds / f"{name}.pem"), "-days", "2", "-extfile", str(funds / f"{name}.ext"))
    spki = {}
    for name in ("client", "operator", "verifier"):
        public = subprocess.run(["openssl", "x509", "-in", str(funds / f"{name}.pem"), "-pubkey", "-noout"], capture_output=True,
                                timeout=60, check=True).stdout
        der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=public, capture_output=True, timeout=60,
                             check=True).stdout
        spki[name] = hashlib.sha256(der).hexdigest()
    for path in funds.iterdir():
        os.chmod(path, 0o600)
    return spki


def funds_fixture(tmp, prefix):
    for tool in ("docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    project = f"{prefix}-{os.getpid()}"
    secrets_dir, fixture, funds = tmp / "secrets", tmp / "fixture", tmp / "funds"
    fixture.mkdir(mode=0o700)
    funds.mkdir(mode=0o700)
    subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
    feed_certificates(fixture)
    funds_terms(funds)
    spki = custody_certificates(funds)
    invites = tmp / "invites"
    private(invites, "")
    private(fixture / "seller.json", "{}")
    env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_ENVIRONMENT": "local",
           "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "",
           "FBX_TAG": project, "FBX_PAGE_FIXTURE": str(fixture), "FBX_FUNDS_FIXTURE": str(funds),
           "FBX_CUSTODY_LEAF_KEYS": spki["client"], "FBX_OPERATOR_LEAF_KEYS": spki["operator"],
           "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
    return project, env, invites, funds


def funds_page(only=None, repeat=1):
    with tempfile.TemporaryDirectory() as tmp:
        project, env, _, _ = funds_fixture(Path(tmp), "fbx-funds-page")
        rc = 1
        try:
            r = compose(project, env, "up", "-d", "--wait", "--quiet-pull", "--build", "front", "page-origin", "mailpit",
                        check=False, timeout=2400, files=FUNDS_FILES)
            if r.returncode != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "60", check=False, files=FUNDS_FILES).stdout
                fail(f"the funds stack did not come up: {r.stderr[-2000:]}\n{logs[-4000:]}")
            stores_in_memory(project, env, files=FUNDS_FILES)
            chosen = ["-e", f"FBX_FUNDS_CHECK={only}", "-e", f"FBX_FUNDS_REPEAT={repeat}"] if only else []
            r = compose(project, env, "run", "--rm", "--no-deps", "-T", *retry_env(), *chosen, "page-test", check=False, timeout=1800,
                        capture=False, files=FUNDS_FILES)
            rc = r.returncode
            if rc != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "40", "exchange", "front", check=False,
                               files=FUNDS_FILES).stdout
                print(logs[-4000:], file=sys.stderr)
        finally:
            down = compose(project, env, "down", "-v", "--remove-orphans", "--timeout", "5", check=False, files=FUNDS_FILES)
        if down.returncode != 0:
            fail(f"the funds stack was not taken down: {down.stderr[-2000:]}")
        if rc != 0:
            fail(f"the funds browser run exited {rc}")


def mainnet_journal(funds):
    sys.path.insert(0, str(ROOT / "check"))
    import datetime

    import journal_lines_selftest as generator
    base = datetime.datetime.now(datetime.UTC).replace(tzinfo=None, microsecond=0) - datetime.timedelta(hours=MAINNET_HOURS_BACK)
    generator.at = lambda minutes, micro=0: (base + datetime.timedelta(minutes=minutes, microseconds=micro)).strftime("%Y-%m-%dT%H:%M:%S.%fZ")
    specs = generator.mainnet_specs()
    specs = specs[:generator.find(specs, "recovery")] + ambiguous_withdrawal(generator)
    doc = generator.mainnet_doc(specs)
    checked = Path(funds) / "mainnet-doc.json"
    private(checked, json.dumps(doc))
    tests = ROOT / "crates" / "fbx-journal" / "tests"
    oracle = subprocess.run([sys.executable, "-I", str(ROOT / "check" / "journal_lines.py"), str(tests / "record_lines.json"),
                             str(tests / "record_lines_format2.json"), str(checked)], capture_output=True, text=True, timeout=600)
    if oracle.returncode != 0:
        failing = [line for line in oracle.stdout.splitlines() if line.startswith("FAIL")]
        fail(f"the mainnet page journal fails the line checker: {failing[:8]} {oracle.stderr[-500:]}")
    lines = [item["line"] for item in doc["journals"][0]["lines"]]
    last = json.loads(lines[-1])
    if any(json.loads(line)["time"] > datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%dT%H:%M:%S.%fZ") for line in lines):
        fail("the mainnet page journal has a record in the future")
    private(funds / "journal.sql", "".join([
        "\\set ON_ERROR_STOP on\n",
        "SELECT fbx_acquire('page-fixture', 10000) AS epoch \\gset\n",
        "SELECT fbx_append(:epoch, ARRAY[", ",".join(f"$fbx${line}$fbx$" for line in lines), "]);\n",
        "SELECT fbx_release(:epoch);\n"]))
    head = {"generation": last["gen"], "seq": last["seq"], "hash": hashlib.sha256(lines[-1].encode()).hexdigest(),
            "bucket": MAINNET_BUCKET}
    private(funds / "checkpoint.json", json.dumps(head))
    private(funds / "mainnet-lines.json", json.dumps(lines))
    return lines


def ambiguous_withdrawal(g):
    a, seat = g.ADDRESSES, g.SEAT_A
    deposit = g.identity(10000, 0, "bitcoin", a["deposit A btc"], None, "deposit btc for the ambiguous withdrawal")
    tx, txid = g.bitcoin_tx([(deposit["txid"], 0)], [(a["W1"], 10000)])
    request = g.Seq("ambiguous request")
    return [
        g.mk("deposit_credited", {"block": g.block("btc ambiguous deposit", 870010), "identity": deposit, "occurrence": 1,
                                  "origin": [a["W1"]], "rail": "BTC/bitcoin"}, g.at(1690), seat),
        g.balance(seat, "BTC", 10000, g.at(1690), reserved=10000),
        g.mk("withdrawal_requested", {"amount": "10000", "client_id": 3, "fee": "0", "rail": "BTC/bitcoin", "to": a["W1"]},
             g.at(1691), seat, "ambiguous request"),
        g.balance(seat, "BTC", 0, g.at(1691), held=10000, reserved=10000),
        g.mk("attempt_authorized", {"amount": "10000", "attempt": 1, "destination": a["W1"], "fence": 3, "id": request,
                                    "inputs_or_nonce": [{"txid": deposit["txid"], "vout": 0}], "kind": "send"}, g.at(1692), seat),
        g.mk("withdrawal_prepared", {"attempt": 1, "change": None, "expiry": None, "fence": 3, "id": request, "kind": "send",
                                     "network_fee": "500", "tx": tx, "txid": txid}, g.at(1692), seat),
        g.mk("withdrawal_broadcast", {"attempt": 1, "id": request, "reason": None, "result": "broadcast"}, g.at(1693), seat),
        g.mk("withdrawal_sent", {"attempt": 1, "id": request, "txid": txid}, g.at(1693), seat),
        g.mk("withdrawal_failed", {"id": request, "network_fee": "0", "occurrence": 1,
                                   "proof": [{"attempt": 1, "spenders": [{"block": g.block("btc spend not ours", 870011),
                                                                           "txid": g.label_hex("a spend not ours, for the page")}]}]},
             g.at(1694), seat),
    ]


def mainnet_page():
    with tempfile.TemporaryDirectory() as tmp:
        project, env, _, funds = funds_fixture(Path(tmp), "fbx-mainnet-page")
        lines = mainnet_journal(funds)
        spki = {}
        for name in ("verifier",):
            public = subprocess.run(["openssl", "x509", "-in", str(funds / f"{name}.pem"), "-pubkey", "-noout"], capture_output=True,
                                    timeout=60, check=True).stdout
            der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=public, capture_output=True, timeout=60,
                                 check=True).stdout
            spki[name] = hashlib.sha256(der).hexdigest()
        shots = Path(os.environ.get("FBX_MAINNET_SHOTS") or Path(tmp) / "shots")
        shots.mkdir(parents=True, exist_ok=True)
        env = {**env, "FBX_VERIFIER_LEAF_KEYS": spki["verifier"], "FBX_SEAL_INTERVAL_MS": MAINNET_SEAL_INTERVAL_MS,
               "FBX_MAINNET_BUCKET": MAINNET_BUCKET, "FBX_MAINNET_SHOTS": str(shots)}
        rc = 1
        try:
            r = compose(project, env, "up", "-d", "--quiet-pull", "--build", "install", check=False, timeout=2400, files=MAINNET_FILES)
            if r.returncode != 0:
                fail(f"the mainnet stack's install did not start: {r.stderr[-2000:]}")
            r = compose(project, env, "ps", "-a", "-q", "install", check=False, timeout=60, files=MAINNET_FILES)
            ids = r.stdout.split()
            if r.returncode != 0 or len(ids) != 1:
                fail(f"the mainnet stack's install is not one container: ps exited {r.returncode} naming {ids}: {r.stderr.strip()[-1000:]}")
            r = subprocess.run(["docker", "wait", ids[0]], env=env, capture_output=True, text=True, timeout=600)
            if r.returncode != 0 or r.stdout.strip() != "0":
                own = compose(project, env, "logs", "--no-color", "--tail", "80", "install", check=False, files=MAINNET_FILES).stdout
                states = compose(project, env, "ps", "-a", "--format", "{{.Service}} {{.State}} {{.Status}}", check=False,
                                 files=MAINNET_FILES).stdout
                logs = compose(project, env, "logs", "--no-color", "--tail", "60", check=False, files=MAINNET_FILES).stdout
                fail(f"the mainnet stack's install failed: wait exited {r.returncode}: {r.stdout.strip()[-300:]} {r.stderr.strip()[-1000:]}\n"
                     f"services:\n{states[-2000:]}\ninstall's log:\n{own[-4000:]}\nall logs:\n{logs[-3000:]}")
            sql = (funds / "journal.sql").read_text()
            r = compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", "journal", check=False, timeout=120,
                        files=MAINNET_FILES, stdin=sql)
            if r.returncode != 0:
                fail(f"the mainnet journal did not load: {r.stderr[-2000:]}")
            print(f"PASS: a mainnet journal of {len(lines)} records, launched {MAINNET_HOURS_BACK} h ago, is in the page stack's journal",
                  flush=True)
            r = compose(project, env, "up", "-d", "--wait", "--quiet-pull", "--build", "front", "page-origin", "mailpit",
                        check=False, timeout=2400, files=MAINNET_FILES)
            if r.returncode != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "60", check=False, files=MAINNET_FILES).stdout
                fail(f"the mainnet stack did not come up: {r.stderr[-2000:]}\n{logs[-4000:]}")
            stores_in_memory(project, env, files=MAINNET_FILES)
            rc = mainnet_browser(project, env)
            if rc != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "40", "exchange", "front", check=False,
                               files=MAINNET_FILES).stdout
                print(logs[-4000:], file=sys.stderr)
        finally:
            down = compose(project, env, "down", "-v", "--remove-orphans", "--timeout", "5", check=False, files=MAINNET_FILES)
        if down.returncode != 0:
            fail(f"the mainnet stack was not taken down: {down.stderr[-2000:]}")
        if rc != 0:
            fail(f"the mainnet browser run exited {rc}")


SEAT_A = "a001"


def seat_sql(identity):
    if not re.fullmatch(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", identity):
        fail(f"the browser named no identity: {identity!r}")
    return ("\\set ON_ERROR_STOP on\n"
            f"\\set identity {identity}\n"
            f"UPDATE account SET account = decode('{int(SEAT_A, 16):032x}', 'hex'), state = 'open' WHERE identity = :'identity';\n"
            f"SELECT 1 / (count(*) = 1)::int FROM account WHERE identity = :'identity' "
            f"AND account = decode('{int(SEAT_A, 16):032x}', 'hex');\n")


def mainnet_browser(project, env):
    args = ["docker", "compose", "-p", project, *MAINNET_FILES, "--profile", "page-test", "run", "--rm", "--no-deps", "-T", *retry_env(), "page-test"]
    browser = subprocess.Popen(args, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    for line in browser.stdout:
        print(line, end="", flush=True)
        if line.startswith("SEAT "):
            r = compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", "identity", check=False,
                        timeout=60, files=MAINNET_FILES, stdin=seat_sql(line.split(" ", 1)[1].strip()))
            if r.returncode != 0:
                rows = compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", "identity", "-c",
                               "SELECT identity, encode(account, 'hex'), state FROM account", check=False, timeout=60,
                               files=MAINNET_FILES)
                print(f"the identity database's accounts: {rows.stdout.strip()[-1500:]} {rows.stderr.strip()[-500:]}", flush=True)
            browser.stdin.write("SEATED\n" if r.returncode == 0 else f"NOT SEATED {r.stderr.strip()[-300:]}\n")
            browser.stdin.flush()
    return browser.wait()


def variants(path, name):
    found = re.search(r"pub enum " + name + r" \{(.*?)\n\}", path.read_text(), re.S)
    if not found:
        fail(f"{path.relative_to(ROOT)} has no pub enum {name}")
    names = re.findall(r"^    ([A-Z]\w*)\b", re.sub(r"///[^\n]*", "", found.group(1)), re.M)
    if not names:
        fail(f"{path.relative_to(ROOT)} enum {name} lists no variant")
    return names


WRAPPED_ARM = re.compile(r'=>\s*\{\s*(\(StatusCode::\w+, "[a-z_]+"\))\s*\},?')
DOWN_ARM = re.compile(r'=>\s*(?:\{\s*)?return Self::down\(Unavailable::\w+, "([a-z_]+)"\)(?:;\s*\})?,?')


def arms(path, start, arm):
    text = path.read_text()
    found = re.search(start, text, re.S)
    if not found:
        fail(f"{path.relative_to(ROOT)} has no {start!r}")
    body = DOWN_ARM.sub(r'=> (StatusCode::SERVICE_UNAVAILABLE, "\1"),', found.group(1))
    body = WRAPPED_ARM.sub(r"=> \1,", body)
    if re.search(r"=>\s*[^\s(\"]", body) or "_ =>" in body:
        fail(f"{path.relative_to(ROOT)} maps a code other than as a plain string arm in {start!r}")
    return dict(re.findall(arm, body))


def refusal_codes():
    crates = ROOT / "crates"
    http = crates / "fbx-api" / "src" / "http.rs"
    named = arms(crates / "fbx-journal" / "src" / "kinds.rs",
                 r"pub fn reject_name\(reason: Reject\) -> &'static str \{\s*match reason \{(.*?)\n    \}",
                 r'Reject::(\w+) => "([a-z_]+)"')
    start = r"Refusal::Typed\(reason\) => \{\s*let \(status, code\) = match reason \{(.*?)\n\s*\};"
    typed = arms(http, start, r'fbx_server::Reason::(\w+) => \(StatusCode::\w+, "([a-z_]+)"\)')
    unavailable = crates / "fbx-api" / "src" / "unavailable.rs"
    answered = arms(unavailable, r"pub const fn code\(self\) -> &'static str \{\s*match self \{(.*?)\n        \}",
                    r'Self::(\w+) => "([a-z_]+)"')
    missing = [v for v in variants(unavailable, "Unavailable") if v not in answered]
    if missing:
        fail(f"the page check could not read a code for every Unavailable variant: missing {missing}")
    for why, said in re.findall(r'Self::down\(Unavailable::(\w+), "([a-z_]+)"\)', re.search(start, http.read_text(), re.S).group(1)):
        if answered.get(why) != said:
            fail(f"http.rs answers a typed refusal with Unavailable::{why}, whose code is {answered.get(why)!r}, not {said!r}")
    for got, path, name in ((named, crates / "fbx-core" / "src" / "engine.rs", "Reject"),
                            (typed, crates / "fbx-server" / "src" / "error.rs", "Reason")):
        missing = [v for v in variants(path, name) if v not in got]
        if missing or not got:
            fail(f"the page check could not read a code for every {name} variant: missing {missing}")
    withdrawal = sorted(set(re.findall(r'withdrawal_error\("([a-z_]+)"\)', http.read_text())))
    if not withdrawal:
        fail("http.rs names no withdrawal_error code")
    return {"order": sorted(set(named.values()) | set(typed.values())),
            "funds": sorted(set(typed.values()) | set(withdrawal))}


def invited_page():
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        project = f"fbx-invite-page-{os.getpid()}"
        secrets_dir, fixture, invites_dir = tmp / "secrets", tmp / "fixture", tmp / "invites"
        for d in (fixture, invites_dir):
            d.mkdir(mode=0o700)
        subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
        feed_certificates(fixture)
        private(fixture / "seller.json", "{}")
        invited = f"invited-{os.urandom(6).hex()}@example.test"
        private(invites_dir / "invites", invited + "\n")
        env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_ENVIRONMENT": "local",
               "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "",
               "FBX_TAG": project, "FBX_PAGE_FIXTURE": str(fixture), "FBX_INVITES_DIR": str(invites_dir),
               "FBX_SEAL_INTERVAL_MS": PILOT_SEAL_INTERVAL_MS,
               "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
        rc = 1
        try:
            r = compose(project, env, "up", "-d", "--wait", "--quiet-pull", "--build", "front", "page-origin", "mailpit",
                        check=False, timeout=2400, files=INVITE_FILES)
            if r.returncode != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "60", check=False, files=INVITE_FILES).stdout
                fail(f"the invite stack did not come up: {r.stderr[-2000:]}\n{logs[-4000:]}")
            stores_in_memory(project, env, files=INVITE_FILES)
            r = compose(project, env, "run", "--rm", "--no-deps", "-T", *retry_env(), "-e", f"FBX_INVITED={invited}",
                        "-e", f"FBX_SEAL_INTERVAL_MS={PILOT_SEAL_INTERVAL_MS}", "page-test", check=False, timeout=1800,
                        capture=False, files=INVITE_FILES)
            rc = r.returncode
            if rc != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "40", "exchange", "front", check=False,
                               files=INVITE_FILES).stdout
                print(logs[-4000:], file=sys.stderr)
        finally:
            down = compose(project, env, "down", "-v", "--remove-orphans", "--timeout", "5", check=False, files=INVITE_FILES)
        if down.returncode != 0:
            fail(f"the invite stack was not taken down: {down.stderr[-2000:]}")
        if rc != 0:
            fail(f"the invite browser run exited {rc}")


def open_sign_ups_before_refusal():
    found = re.findall(r"^pub const OPEN_REGISTRATIONS_PER_UNIT: u32 = (\d+);$", (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text(), re.M)
    if len(found) != 1:
        fail("crates/fbx-budget/src/lib.rs names OPEN_REGISTRATIONS_PER_UNIT not once")
    return found[0]


def open_page():
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        project = f"fbx-open-page-{os.getpid()}"
        secrets_dir, fixture = tmp / "secrets", tmp / "fixture"
        fixture.mkdir(mode=0o700)
        subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
        feed_certificates(fixture)
        private(fixture / "seller.json", "{}")
        shots = Path(os.environ.get("FBX_OPEN_SHOTS") or tmp / "shots")
        shots.mkdir(parents=True, exist_ok=True)
        env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_ENVIRONMENT": "local",
               "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "",
               "FBX_TAG": project, "FBX_PAGE_FIXTURE": str(fixture), "FBX_OPEN_SHOTS": str(shots),
               "FBX_SEAL_INTERVAL_MS": PILOT_SEAL_INTERVAL_MS,
               "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
        rc = 1
        try:
            r = compose(project, env, "up", "-d", "--wait", "--quiet-pull", "--build", "front", "page-origin", "mailpit",
                        check=False, timeout=2400, files=OPEN_FILES)
            if r.returncode != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "60", check=False, files=OPEN_FILES).stdout
                fail(f"the open sign-up stack did not come up: {r.stderr[-2000:]}\n{logs[-4000:]}")
            stores_in_memory(project, env, files=OPEN_FILES)
            r = compose(project, env, "run", "--rm", "--no-deps", "-T", *retry_env(), "-e",
                        f"FBX_OPEN_SIGN_UPS_BEFORE_REFUSAL={open_sign_ups_before_refusal()}", "page-test", check=False, timeout=1800,
                        capture=False, files=OPEN_FILES)
            rc = r.returncode
            if rc != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "40", "exchange", "front", check=False,
                               files=OPEN_FILES).stdout
                print(logs[-4000:], file=sys.stderr)
            else:
                operator_reads_the_feedback(project, env, shots)
                daily_places_follow_real_kratos_answers(project, env)
        finally:
            down = compose(project, env, "down", "-v", "--remove-orphans", "--timeout", "5", check=False, files=OPEN_FILES)
        if down.returncode != 0:
            fail(f"the open sign-up stack was not taken down: {down.stderr[-2000:]}")
        if rc != 0:
            fail(f"the open sign-up browser run exited {rc}")


def daily_places_follow_real_kratos_answers(project, env):
    r = compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", "identity", "-tA", "-F", "=", "-c",
                "SELECT kind, n FROM daily_count ORDER BY kind", check=False, timeout=120, files=OPEN_FILES)
    if r.returncode != 0:
        fail(f"the day's counts were not read: {r.stderr[-500:]}")
    held = dict(line.split("=") for line in r.stdout.split())
    made = open_sign_ups_before_refusal()
    r = compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", "identity", "-tA", "-c",
                "SELECT count(*) FROM page_error WHERE identity IS NULL", check=False, timeout=120, files=OPEN_FILES)
    if r.returncode != 0:
        fail(f"the stored page errors were not counted: {r.stderr[-500:]}")
    reported = int(r.stdout.strip())
    want = {"registrations": made, "emails": made, "feedback": str(1 + reported)}
    if held != want:
        fail(f"after {made} sign-ups answered by the real Kratos, one refused by the network limit and one signed-out and one signed-in feedback message and {reported} signed-out page errors (which share the feedback place), the day's places are {held}, not {want}")
    print("PASS: the_days_places_equal_the_registrations_the_real_kratos_answered_200_to_and_a_refused_sign_up_took_none", flush=True)


def operator_reads_the_feedback(project, env, shots):
    said = (shots / "words.txt").read_text().splitlines()
    (shots / "words.txt").unlink()
    r = compose(project, env, "exec", "-T", "exchange", "fbx-exchange", "feedback", check=False, timeout=120, files=OPEN_FILES)
    if r.returncode != 0:
        fail(f"the operator's feedback command exited {r.returncode}: {r.stderr[-1000:]}")
    rows = [json.loads(line) for line in r.stdout.splitlines()]
    by = {row["message"]: row for row in rows}
    if sorted(by) != sorted(said):
        fail(f"the operator's feedback command listed {sorted(by)}, not the two messages the browser sent {sorted(said)}")
    signed, visitor = by[said[0]], by[said[1]]
    if not (signed["may_reply"] is True and signed["view"] == "account" and re.fullmatch(r"[0-9a-f-]{36}", signed["identity"] or "")
            and re.fullmatch(r"[0-9a-f]{32}", signed["account"] or "") and signed["agent"]):
        fail(f"the signed-in feedback is not stored with its tick, view, identity, account and browser: {signed}")
    if not (visitor["may_reply"] is False and visitor["view"] == "sign-in" and visitor["identity"] is None and visitor["agent"]):
        fail(f"the signed-out feedback is not stored as a visitor's: {visitor}")
    again = compose(project, env, "exec", "-T", "exchange", "fbx-exchange", "feedback", check=False, timeout=120, files=OPEN_FILES)
    if again.returncode != 0 or again.stdout.strip():
        fail(f"the operator's second read listed feedback again: {again.stdout[-300:]} {again.stderr[-300:]}")
    print("PASS: the_operator_reads_each_new_feedback_once_with_its_account_view_browser_and_reply_tick_after_the_browser_sent_it", flush=True)


CADDY_LOST = re.compile(r"handle @lost \{.*?header Retry-After (\d+)\s+respond `(\{.*?\})` 502", re.S)


def caddy_lost():
    found = CADDY_LOST.search((ROOT / "deploy" / "front" / "Caddyfile").read_text())
    if not found:
        fail("deploy/front/Caddyfile has no handle @lost block answering a JSON 502 with Retry-After")
    body = json.loads(found.group(2))
    if body.get("code") != "upstream_lost" or body.get("outcome") != "unknown":
        fail(f"the Caddyfile's 502 is not upstream_lost with an unknown outcome: {body}")
    return json.dumps({"body": found.group(2), "retry_after": found.group(1)})


def tools():
    for tool in ("docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")


def privileged_seconds():
    found = re.findall(r"^\s*privileged_session_max_age:\s*(\d+)(s|m)\s*$", (ROOT / "deploy" / "kratos" / "kratos.yml").read_text(), re.M)
    if len(found) != 1:
        fail("deploy/kratos/kratos.yml names no single privileged_session_max_age in seconds or minutes")
    number, unit = found[0]
    return int(number) * (60 if unit == "m" else 1)


def main_page(stage=None, only=None):
    chosen = ["-e", f"FBX_PAGE_ONLY={only}"] if only else []
    if os.environ.get("FBX_DOCS_SHOTS"):
        shots = Path(os.environ["FBX_DOCS_SHOTS"])
        shots.mkdir(parents=True, exist_ok=True)
        chosen += ["-v", f"{shots}:/shots"]
    main_stack(["-e", f"FBX_REFUSAL_CODES={json.dumps(refusal_codes())}", "-e", f"FBX_PRIVILEGED_SESSION_S={privileged_seconds()}",
                *chosen, "-e", f"FBX_PAGE_STAGE={stage or ''}", "page-test"], leaderboard=only == "leaderboard")


CACHE_OLD = ROOT / "check" / "page_e2e" / "cache_old"
CACHE_RELEASES = {"old": {"html": "FBX", "color_bg": "", "js": "old"},
                  "a": {"html": "FbatchEx: test-money BTC/USDT exchange for bots and AI agents", "color_bg": "#0A0A0A", "js": "a"},
                  "b": {"html": "FbatchEx: test-money BTC/USDT exchange for bots and AI agents", "color_bg": "#0B0B0B", "js": "b"}}
CADDY_SERVING = '"msg":"serving initial configuration"'


def aged(path, when):
    for item in [path, *path.rglob("*")]:
        os.utime(item, (when, when))


def docker(*args, timeout=600):
    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=False)
    if r.returncode != 0:
        fail(f"docker {args[0]} exited {r.returncode}: {r.stderr.strip()[-1500:]}")
    return r.stdout


def cache_release(tmp, tag, name, when):
    context = tmp / name
    shutil.copytree(ROOT / "deploy" / "front", context)
    with open(context / "site" / "app.css", "a") as f:
        f.write(f"\n:root {{\n  --color-bg: {CACHE_RELEASES[name]['color_bg']};\n}}\n")
    with open(context / "site" / "app.js", "a") as f:
        f.write(f'\ndocument.documentElement.dataset.fbxRelease = "{CACHE_RELEASES[name]["js"]}";\n')
    aged(context, when)
    image = f"fbx-front:{tag}-{name}"
    override = tmp / f"{name}.compose.json"
    override.write_text(json.dumps({"services": {"front": {"image": image, "build": {"context": str(context)}}}}))
    env = {**os.environ, "FBX_TAG": tag, "FBX_ENVIRONMENT": "local", "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid())}
    r = subprocess.run(["docker", "compose", "-p", f"{tag}-{name}", "-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(override),
                        "build", "-q", "front"], env=env, capture_output=True, text=True, timeout=2400, check=False)
    if r.returncode != 0:
        fail(f"the front image of release {name} did not build: {r.stderr[-1500:]}")
    return image


def cache_serving(container):
    logs = subprocess.Popen(["docker", "logs", "-f", container], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    seen = []
    for line in logs.stdout:
        seen.append(line)
        if CADDY_SERVING in line:
            logs.kill()
            logs.wait()
            return
    logs.wait()
    fail(f"{container} stopped before Caddy served: {''.join(seen)[-1500:]}")


def cache_front(tag, name, images, old):
    container = f"{tag}-front-{name}"
    args = ["run", "-d", "--name", container, "--network", f"container:{tag}-net", "--cap-drop", "ALL",
            "--security-opt", "no-new-privileges:true", "--read-only", "--tmpfs", "/data:uid=65532", "--tmpfs", "/config:uid=65532"]
    if name == "old":
        args += ["-v", f"{old / 'Caddyfile'}:/etc/caddy/Caddyfile:ro", "-v", f"{old / 'site'}:/srv/site:ro"]
    docker(*args, images["a" if name == "old" else name])
    cache_serving(container)
    return container


def cache_page():
    tag = f"fbx-cache-{os.getpid()}"
    when = int(time.time()) // 2
    images = {}
    rc = 1
    try:
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            os.chmod(tmp, 0o755)
            old = tmp / "old"
            shutil.copytree(CACHE_OLD, old)
            aged(old, when)
            for name in ("a", "b"):
                images[name] = cache_release(tmp, tag, name, when)
            images["test"] = f"fbx-page-test:{tag}"
            docker("build", "-q", "-t", images["test"], str(ROOT / "check" / "page_e2e"), timeout=2400)
            docker("run", "-d", "--name", f"{tag}-net", "--network", "none", "--user", "65532:65532", "--cap-drop", "ALL",
                   "--security-opt", "no-new-privileges:true", "--read-only", "--entrypoint", "sleep", images["a"], "infinity")
            browser = subprocess.Popen(
                ["docker", "run", "-i", "--rm", "--name", f"{tag}-browser", "--network", f"container:{tag}-net",
                 "--user", f"{os.getuid()}:{os.getgid()}", "--cap-drop", "ALL", "--security-opt", "no-new-privileges:true",
                 "--shm-size", "1g", "-e", "HOME=/tmp", "--tmpfs", "/tmp", "-e", f"FBX_CACHE_RELEASES={json.dumps(CACHE_RELEASES)}",
                 "-e", f"FBX_CACHE_LAST_MODIFIED={email.utils.formatdate(when, usegmt=True)}",
                 "--entrypoint", "python3", images["test"], "-I", "-u", "/test/cache_browser.py"],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            front = None
            for line in browser.stdout:
                print(line, end="", flush=True)
                if line.startswith("SWAP "):
                    name = line.split()[1]
                    if front is not None:
                        docker("rm", "-f", front)
                    front = cache_front(tag, name, images, old)
                    browser.stdin.write(f"SWAPPED {name}\n")
                    browser.stdin.flush()
            rc = browser.wait()
    finally:
        names = subprocess.run(["docker", "ps", "-aq", "--filter", f"name=^{tag}-"], capture_output=True, text=True,
                               check=False).stdout.split()
        if names:
            subprocess.run(["docker", "rm", "-f", "-v", *names], capture_output=True, check=False)
        for image in images.values():
            subprocess.run(["docker", "image", "rm", image], capture_output=True, check=False)
    if rc != 0:
        fail(f"the cache browser run exited {rc}")
    print("PASS: after a swap of the front, an ordinary reload and a new tab show one release's HTML, stylesheet and script", flush=True)


def main_check():
    tools()
    main_page()
    main_page(only="leaderboard")
    cache_page()
    invited_page()
    open_page()


def guest_refusal(project, env):
    budget = (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text()
    limit = re.findall(r"^pub const FAUCET_PER_UNIT: u32 = (\d+);$", budget, re.M)
    if len(limit) != 1:
        fail("crates/fbx-budget/src/lib.rs names FAUCET_PER_UNIT not once")
    sql = (
        "INSERT INTO competition_faucet (day, kind, subject, n) "
        f"SELECT DISTINCT (now() AT TIME ZONE 'UTC')::date, kind, subject, {limit[0]} "
        "FROM competition_faucet WHERE kind = 'network' "
        "ON CONFLICT (day, kind, subject) DO UPDATE SET n = EXCLUDED.n"
    )
    compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-v", "ON_ERROR_STOP=1",
            "-U", "postgres", "-d", "identity", "-c", sql)
    return compose(project, env, "run", "--rm", "--no-deps", "-T", "-e", "FBX_PAGE_ONLY=guest-refused",
                   "page-test", check=False, capture=False).returncode


def walk_check():
    tools()
    main_page(only="walk")


def funds_check():
    tools()
    funds_page()
    mainnet_page()
    funds = subprocess.run([sys.executable, "-I", str(ROOT / "check" / "page_e2e" / "custody_driver_selftest.py")], timeout=3600)
    if funds.returncode != 0:
        fail(f"the funds stack's custody driver self-test exited {funds.returncode}")


def main():
    main_check()
    funds_check()


def outage_page(repeat):
    if repeat < 1:
        fail(f"the outage check's repeat must be 1 or more, not {repeat}")
    main_stack(["-e", f"FBX_OUTAGE_REPEAT={repeat}", "--entrypoint", "python3", "page-test", "-I", "-u", "/test/outage_browser.py"])


def seed_finished_league_weeks(project, env):
    sql = "SELECT seq, encode(hash, 'hex') FROM journal ORDER BY seq LIMIT 1"
    anchor = compose(project, env, "exec", "-T", "postgres", "psql", "-U", "postgres",
                     "-d", "journal", "-tA", "-F", " ", "-c", sql)
    seq, digest = anchor.stdout.split()
    if not seq.isdecimal() or not re.fullmatch(r"[0-9a-f]{64}", digest):
        fail("the league fixture has no public journal anchor")
    rows = []
    for day in ("2020-01-06", "2020-01-13"):
        week = f"{day}T00:00:00.000000Z"
        report = {
            "starts_at": week, "ranked": [], "house_only": True,
            "market": {"batches": 2, "volume": "40.000000", "largest_batch": None, "widest_move": None},
            "house": [{
                "rank": None, "house": True, "name": "house-maker", "model_claimed": "M" * 100,
                "pnl": "3120.000000", "volume": "40.000000", "fills": 412,
                "detail": {
                    "order_count": 432, "resting_percent": "81.00", "aggressor_percent": "19.00",
                    "average_price": "100000.00", "average_reference": "99000.00",
                    "best_batch": None, "worst_batch": None,
                },
            }],
        }
        if day == "2020-01-06":
            report.update(agents_registered=False, house_only=False, house=[])
        rows.append(f"('{week}', {seq}, decode('{digest}', 'hex'), '{json.dumps(report)}')")
    sql = "INSERT INTO league_week_archive (starts_at, watermark, journal_hash, report) VALUES " + ", ".join(rows)
    compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-v", "ON_ERROR_STOP=1",
            "-U", "postgres", "-d", "identity", "-c", sql)


def main_stack(page_test, leaderboard=False):
    lost = caddy_lost()
    project = f"fbx-page-{os.getpid()}"
    with tempfile.TemporaryDirectory() as tmp:
        secrets_dir, fixture = Path(tmp) / "secrets", Path(tmp) / "fixture"
        fixture.mkdir(mode=0o700)
        subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
        feed_certificates(fixture)
        env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_ENVIRONMENT": "local",
               "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "",
               "FBX_TAG": project, "FBX_PAGE_FIXTURE": str(fixture), "FBX_PAGE_ORIGIN": "http://127.0.0.1:8080",
               "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
        if leaderboard:
            env["FBX_LEADERBOARD_MIN_DAYS"] = "1"
        rc = 1
        try:
            r = compose(project, env, "up", "-d", "--wait", "--quiet-pull", "--build", "front", "page-origin",
                        "mailpit", check=False, timeout=2400)
            if r.returncode != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "60", check=False).stdout
                fail(f"the stack did not come up: {r.stderr[-2000:]}\n{logs[-4000:]}")
            stores_in_memory(project, env)
            r = compose(project, env, "exec", "-T", "exchange", "fbx-exchange", "key", "create", "--account", "new",
                        "--scope", "trade", check=False, timeout=120)
            if r.returncode != 0:
                fail(f"the second account's key was not made: {r.stderr[-1000:]}")
            line = r.stdout.strip()
            if set(json.loads(line)) != {"account", "id", "scope", "secret"}:
                fail("the key command printed something other than one key line")
            if leaderboard:
                r = compose(project, env, "exec", "-T", "exchange", "fbx-exchange", "key", "create", "--account", "new",
                            "--scope", "trade", check=False, timeout=120)
                if r.returncode != 0:
                    fail(f"the operator bot's key was not made: {r.stderr[-1000:]}")
                bot = json.loads(r.stdout.strip())
                if set(bot) != {"account", "id", "scope", "secret"} or not re.fullmatch(r"[0-9a-f]{32}", bot["account"]):
                    fail("the key command printed something other than one key line for the operator bot")
                compose(project, env, "exec", "-T", "postgres", "psql", "-q", "-v", "ON_ERROR_STOP=1",
                        "-U", "postgres", "-d", "identity", "-c",
                        f"INSERT INTO leaderboard_profile (account, name, operator) VALUES (decode('{bot['account']}', 'hex'), 'house-bot', true)")
                line = json.dumps({**json.loads(line), "operator": bot})
                seed_finished_league_weeks(project, env)
            private(fixture / "seller.json", line)
            r = compose(project, env, "run", "--rm", "--no-deps", "-T", *retry_env(), "-e", f"FBX_CADDY_LOST={lost}", *page_test,
                        check=False, timeout=1800, capture=False)
            rc = r.returncode
            if rc == 0 and "FBX_PAGE_ONLY=walk" in page_test:
                rc = guest_refusal(project, env)
            if rc != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "40", "exchange", "front", check=False).stdout
                print(logs[-4000:], file=sys.stderr)
        finally:
            down = compose(project, env, "down", "-v", "--remove-orphans", "--timeout", "5", check=False)
        if down.returncode != 0:
            fail(f"the stack was not taken down: {down.stderr[-2000:]}")
        if rc != 0:
            fail(f"the browser run exited {rc}")


if __name__ == "__main__":
    if len(sys.argv) == 1:
        main()
    elif sys.argv[1:] == ["main-check"]:
        main_check()
    elif sys.argv[1:] == ["walk-check"]:
        walk_check()
    elif sys.argv[1:] == ["funds-check"]:
        funds_check()
    elif sys.argv[1:] == ["password-check"]:
        tools()
        main_page(only="password")
    elif sys.argv[1:] == ["keys-check"]:
        tools()
        main_page(only="keys")
    elif sys.argv[1:] == ["leaderboard-check"]:
        tools()
        main_page(only="leaderboard")
    elif sys.argv[1:] == ["layout-check"]:
        tools()
        main_page(only="layout")
    elif sys.argv[1:] == ["docs-check"]:
        tools()
        main_page(only="docs")
    elif sys.argv[1:] == ["order-check"]:
        tools()
        main_page("order")
    elif sys.argv[1:] == ["mainnet-check"]:
        tools()
        mainnet_page()
    elif sys.argv[1:] == ["cache-check"]:
        tools()
        cache_page()
    elif sys.argv[1:] == ["invite-check"]:
        tools()
        invited_page()
    elif sys.argv[1:] == ["open-check"]:
        tools()
        open_page()
    elif len(sys.argv) == 4 and sys.argv[1] == "funds-check":
        tools()
        funds_page(sys.argv[2], int(sys.argv[3]))
    elif len(sys.argv) == 3 and sys.argv[1] == "outage-check":
        tools()
        outage_page(int(sys.argv[2]))
    else:
        fail("usage: page_e2e.py [walk-check | main-check | funds-check | mainnet-check | leaderboard-check | layout-check | keys-check | docs-check | order-check | password-check | cache-check | invite-check | open-check | funds-check NAME REPEAT | outage-check REPEAT]")
