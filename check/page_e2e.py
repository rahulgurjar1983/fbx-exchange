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


STORES = {"postgres": "/var/lib/postgresql/data", "minio": "/data"}


def stores_in_memory(project, env):
    for service, path in STORES.items():
        r = compose(project, env, "exec", "-T", service, "cat", "/proc/mounts", check=False, timeout=60)
        if r.returncode != 0:
            fail(f"the {service} container's mounts could not be read: {r.stderr[-1000:]}")
        kinds = [fields[2] for fields in (line.split() for line in r.stdout.splitlines())
                 if len(fields) > 2 and fields[1] == path]
        if kinds != ["tmpfs"]:
            fail(f"the page check's {service} keeps {path} on {kinds or 'no mount'}, not a tmpfs (plan 1zd)")
    print("PASS: the page check's journal database and MinIO keep their data in memory (tmpfs)", flush=True)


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
            stores_in_memory(project, env)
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


if __name__ == "__main__":
    main()
