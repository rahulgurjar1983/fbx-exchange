import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FILES = ["-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(ROOT / "deploy" / "compose.identity.yaml"),
         "-f", str(ROOT / "check" / "smoke.compose.yaml"), "-f", str(ROOT / "check" / "page_e2e.compose.yaml")]
FUNDS_FILES = [*FILES, "-f", str(ROOT / "check" / "page_e2e.funds.compose.yaml")]
FUNDS_LIMIT_SATS = "50000"
FUNDS_MINIMUM_SATS = "10000"


def fail(message):
    sys.exit(f"FAIL: {message}")


def compose(project, env, *args, check=True, timeout=600, capture=True):
    return subprocess.run(["docker", "compose", "-p", project, *FILES, *args], env=env, capture_output=capture,
                          text=True, check=check, timeout=timeout)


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


def operator_key():
    with tempfile.TemporaryDirectory() as d:
        key = Path(d) / "operator.pem"
        openssl("genpkey", "-algorithm", "ed25519", "-out", str(key))
        der = subprocess.run(["openssl", "pkey", "-in", str(key), "-pubout", "-outform", "DER"], capture_output=True,
                             timeout=60, check=True).stdout
        return der[-32:].hex()


def funds_terms(path):
    unlimited = {"day": None, "exchange_day": None, "net": None}
    btc = {"day": FUNDS_LIMIT_SATS, "exchange_day": FUNDS_LIMIT_SATS, "net": FUNDS_LIMIT_SATS}
    body = {"limits": {"BTC": {"ceiling": "2100000000000000", **btc},
                       "ETH": {"ceiling": "1000000000000000000000000000", **unlimited},
                       "TRX": {"ceiling": "1000000000000000000", **unlimited},
                       "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"}},
            "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10000000000, "max_value": "1000000000000",
                                     "min_price": 1}},
            "operators": sorted([operator_key(), operator_key()]),
            "rails": [{"minimum": FUNDS_MINIMUM_SATS, "rail": "BTC/bitcoin-testnet4", "token": None}]}
    private(path, json.dumps(body))


def custody_certificates(funds):
    for ca in ("ca", "client-ca"):
        openssl("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(funds / f"{ca}.key"),
                "-out", str(funds / f"{ca}.pem"), "-days", "2", "-subj", f"/CN=fbx page check custody {ca}",
                "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
    for name, usage, names, ca in (("server", "serverAuth", "IP:127.0.0.1,DNS:localhost,DNS:exchange", "ca"),
                                   ("client", "clientAuth", "DNS:custody", "client-ca")):
        (funds / f"{name}.ext").write_text(f"subjectAltName={names}\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage={usage}\n")
        openssl("req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(funds / f"{name}.key"),
                "-out", str(funds / f"{name}.csr"), "-subj", f"/CN={name}")
        openssl("x509", "-req", "-in", str(funds / f"{name}.csr"), "-CA", str(funds / f"{ca}.pem"), "-CAkey", str(funds / f"{ca}.key"),
                "-CAcreateserial", "-out", str(funds / f"{name}.pem"), "-days", "2", "-extfile", str(funds / f"{name}.ext"))
    public = subprocess.run(["openssl", "x509", "-in", str(funds / "client.pem"), "-pubkey", "-noout"], capture_output=True,
                            timeout=60, check=True).stdout
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=public, capture_output=True, timeout=60,
                         check=True).stdout
    for path in funds.iterdir():
        os.chmod(path, 0o600)
    return hashlib.sha256(der).hexdigest()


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
    funds_terms(funds / "terms.json")
    spki = custody_certificates(funds)
    invites = tmp / "invites"
    private(invites, "")
    env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_ENVIRONMENT": "local",
           "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "",
           "FBX_TAG": project, "FBX_PAGE_FIXTURE": str(fixture), "FBX_FUNDS_FIXTURE": str(funds),
           "FBX_CUSTODY_LEAF_KEYS": spki, "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
    return project, env, invites, funds


def main():
    for tool in ("docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    project = f"fbx-page-{os.getpid()}"
    with tempfile.TemporaryDirectory() as tmp:
        secrets_dir, fixture = Path(tmp) / "secrets", Path(tmp) / "fixture"
        fixture.mkdir(mode=0o700)
        subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
        feed_certificates(fixture)
        env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_ENVIRONMENT": "local",
               "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "",
               "FBX_TAG": project, "FBX_PAGE_FIXTURE": str(fixture),
               "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
        rc = 1
        try:
            r = compose(project, env, "up", "-d", "--wait", "--quiet-pull", "--build", "front", "page-origin",
                        "mailpit", check=False, timeout=2400)
            if r.returncode != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "60", check=False).stdout
                fail(f"the stack did not come up: {r.stderr[-2000:]}\n{logs[-4000:]}")
            r = compose(project, env, "exec", "-T", "exchange", "fbx-exchange", "key", "create", "--account", "new",
                        "--scope", "trade", check=False, timeout=120)
            if r.returncode != 0:
                fail(f"the second account's key was not made: {r.stderr[-1000:]}")
            line = r.stdout.strip()
            if set(json.loads(line)) != {"account", "id", "scope", "secret"}:
                fail("the key command printed something other than one key line")
            private(fixture / "seller.json", line)
            r = compose(project, env, "run", "--rm", "--no-deps", "-T", "page-test", check=False, timeout=1800,
                        capture=False)
            rc = r.returncode
            if rc != 0:
                logs = compose(project, env, "logs", "--no-color", "--tail", "40", "exchange", "front", check=False).stdout
                print(logs[-4000:], file=sys.stderr)
        finally:
            down = compose(project, env, "down", "-v", "--remove-orphans", "--timeout", "5", check=False)
        if down.returncode != 0:
            fail(f"the stack was not taken down: {down.stderr[-2000:]}")
        if rc != 0:
            fail(f"the browser run exited {rc}")
    funds = subprocess.run([sys.executable, "-I", str(ROOT / "check" / "page_e2e" / "custody_driver_selftest.py")], timeout=3600)
    if funds.returncode != 0:
        fail(f"the funds stack's custody driver self-test exited {funds.returncode}")


if __name__ == "__main__":
    main()
