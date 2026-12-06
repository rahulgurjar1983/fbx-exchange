import base64
import hashlib
import http.client
import http.cookiejar
import json
import os
import random
import re
import secrets
import shutil
import ssl
import subprocess
import sys
import threading
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(ROOT / "check"))
import fbx_request
import pilot_identity_local as pil
import try_host

DEPLOY = ROOT / "deploy"
RIG = Path(os.environ.get("FBX_RIG_DIR") or sys.exit("FBX_RIG_DIR must name an empty rig directory")).resolve()
TAG = os.environ.get("FBX_RIG_NAME", "g14")
if not re.fullmatch(r"[a-z0-9]{1,24}", TAG):
    sys.exit("FBX_RIG_NAME must be 1 to 24 lowercase letters or digits")
NETWORK = os.environ.get("FBX_RIG_NETWORK", f"{TAG}-rig-s3")
BACKUP_NETWORK = f"{NETWORK}-backup"
PRIMARY, RESTORED, S3 = f"{TAG}p", f"{TAG}r", f"{TAG}s3"
OLD_DISK = f"{TAG}-old-host-postgres"
USERS = int(os.environ.get("FBX_RIG_USERS", "6"))
TRAFFIC_S = int(os.environ.get("FBX_RIG_TRAFFIC_S", "1800"))
GROW_TO = int(os.environ.get("FBX_RIG_GROW_TO", "0"))
CORRUPT_PREFIX = os.environ.get("FBX_RIG_CORRUPT_PREFIX") == "1"
BACKUP_BUCKET = "fbx-database-backup"
ARCHIVE_BUCKET = "fbx-journal"
STACK_FILES = ["compose.yaml", "compose.identity.yaml", "compose.invites.yaml", "compose.backup.yaml"]
STEPS = RIG / "steps.jsonl"
STATE = RIG / "state.json"
LOCK = threading.Lock()


def say(*a):
    print(f"[{time.strftime('%H:%M:%S', time.gmtime())}Z]", *a, flush=True)


def now():
    return time.time()


def utc(t):
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t)) + f".{int(t % 1 * 1000):03d}Z"


def load_average():
    return Path("/proc/loadavg").read_text().split()[0]


START_LOAD = {}


def start():
    t = now()
    START_LOAD[t] = load_average()
    return t


def record(step, started, rc, **extra):
    line = {"step": step, "start": utc(started), "end": utc(now()), "seconds": round(now() - started, 1), "rc": rc,
            "load_at_start": START_LOAD.get(started), "load_at_end": load_average(), **extra}
    with LOCK, STEPS.open("a") as f:
        f.write(json.dumps(line, sort_keys=True) + "\n")
    say(f"STEP {step} rc={rc} {line['seconds']} s", json.dumps(extra, sort_keys=True)[:400])
    return line


def load():
    return json.loads(STATE.read_text()) if STATE.exists() else {}


def save(state):
    tmp = STATE.with_suffix(".tmp")
    tmp.write_text(json.dumps(state, indent=1, sort_keys=True))
    tmp.replace(STATE)


def run(args, env=None, timeout=1800, check=True, stdin=None):
    try:
        r = subprocess.run(args, env=env, capture_output=True, text=True, timeout=timeout, input=stdin)
    except subprocess.TimeoutExpired:
        raise RuntimeError(f"{args[0]} timed out after {timeout} s") from None
    if check and r.returncode != 0:
        raise RuntimeError(f"{args[0]} exited {r.returncode}: {r.stderr[-3000:]} {r.stdout[-2000:]}")
    return r


def files(extra=()):
    out = []
    for name in STACK_FILES:
        out += ["-f", str(DEPLOY / name)]
    for path in [ROOT / "check" / "smoke.compose.yaml", HERE / "rig.compose.yaml", *extra]:
        out += ["-f", str(path)]
    return out


HOST_USERS = {"primary": "fbx-exchange-primary", "restored": "fbx-exchange-restored"}
BACKUP_USERS = {"primary": "fbx-backup-primary", "restored": "fbx-backup-restored"}


def stack_env(secrets_dir, invites_dir, host="primary"):
    e = {k_: v for k_, v in os.environ.items() if not k_.startswith(("FBX_", "AWS_", "PGBACKREST_"))}
    e.update({
        "FBX_SECRETS": str(secrets_dir), "FBX_INVITES_DIR": str(invites_dir), "FBX_ENVIRONMENT": "certification",
        "FBX_RETENTION_DAYS": "1", "FBX_ARCHIVE_EXPIRY_DAYS": "2", "FBX_SEAL_INTERVAL_MS": "500",
        "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "",
        "FBX_TAG": TAG, "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc"),
        "FBX_RIG_NETWORK": NETWORK, "FBX_RIG_BACKUP_NETWORK": BACKUP_NETWORK, "FBX_RIG_DIR": str(RIG),
        "FBX_DATABASE_BACKUP_BUCKET": BACKUP_BUCKET, "FBX_DATABASE_BACKUP_REGION": "us-west-2",
        "FBX_DATABASE_BACKUP_ENDPOINT": "dbbackup",
        "FBX_RIG_S3_USER": HOST_USERS[host], "FBX_RIG_HOST_S3": str(RIG / "hosts" / host / "s3.env"),
        "FBX_RIG_HOST_BACKUP": str(RIG / "hosts" / host / "backup.env"),
        "FBX_RIG_RATE": "1000" if GROW_TO else "20", "FBX_RIG_PEER_RATE": "100000" if GROW_TO else "100",
        "FBX_RIG_KEY_BURST": "200" if GROW_TO else "5",
    })
    return e


class StopLine(Exception):
    pass


def stop_unless(ok, why):
    if not ok:
        raise StopLine(why)


def dbbackup_mc(env, script):
    root = (RIG / "s3" / "dbbackup.env").read_text().split("=", 1)[1].strip()
    return run(["docker", "run", "--rm", "--network", NETWORK, "-e", f"MC_HOST_b=https://fbx-backup:{root}@dbbackup:9000",
                "-e", "MC_CONFIG_DIR=/tmp/mc", "--entrypoint", "sh", f"fbx-minio:{TAG}", "-c", script], env=env)


def backup_user(env, host):
    secret = secrets.token_hex(24)
    policy = json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Action": ["s3:*"],
                         "Resource": [f"arn:aws:s3:::{BACKUP_BUCKET}", f"arn:aws:s3:::{BACKUP_BUCKET}/*"]}]})
    dbbackup_mc(env, f"printf '%s' '{policy}' > /tmp/p.json && mc --insecure admin policy create b fbx-dbbackup /tmp/p.json >/dev/null "
                     f"&& mc --insecure admin user add b {BACKUP_USERS[host]} {secret} >/dev/null "
                     f"&& mc --insecure admin policy attach b fbx-dbbackup --user {BACKUP_USERS[host]} >/dev/null")
    path = RIG / "hosts" / host / "backup.env"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"PGBACKREST_REPO1_S3_KEY={BACKUP_USERS[host]}\nPGBACKREST_REPO1_S3_KEY_SECRET={secret}\n")
    os.chmod(path, 0o600)


def host_user(env, host):
    secret = secrets.token_hex(24)
    records_mc(env, "admin", "user", "add", "r", HOST_USERS[host], secret)
    records_mc(env, "admin", "policy", "attach", "r", "fbx-journal", "--user", HOST_USERS[host])
    path = RIG / "hosts" / host / "s3.env"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"AWS_SECRET_ACCESS_KEY={secret}\n")
    os.chmod(path, 0o600)


def compose(project, env, *args, extra=(), timeout=1800, check=True):
    return run(["docker", "compose", "-p", project, *files(extra), *args], env=env, timeout=timeout, check=check)


def s3_compose(env, *args, timeout=900, check=True):
    return run(["docker", "compose", "-p", S3, "-f", str(DEPLOY / "compose.yaml"), "-f", str(HERE / "s3.compose.yaml"), *args],
               env=env, timeout=timeout, check=check)


def published(project, env, service, inner, *, extra=()):
    out = compose(project, env, "port", service, str(inner), extra=extra).stdout.strip()
    m = re.fullmatch(r"127\.0\.0\.1:(\d+)", out)
    if not m:
        raise RuntimeError(f"{project} {service}:{inner} is not published on 127.0.0.1: {out!r}")
    return int(m.group(1))


def stack_handle(project, env, invites):
    s = pil.Stack(project, env, invites)
    s.compose = lambda *args, timeout=600: subprocess.run(["docker", "compose", "-p", project, *files(), *args], env=env,
                                                         capture_output=True, text=True, timeout=timeout, check=False)
    s.base = f"http://127.0.0.1:{published(project, env, 'exchange', 8081)}"
    s.auth = s.base + "/auth"
    s.mailpit = f"http://127.0.0.1:{published(project, env, 'mailpit', 8025)}"
    return s


def aws_cli(env, *args, check=True):
    ca = RIG / "s3" / "certs" / "public.crt"
    secret = (RIG / "s3" / "dbbackup.env").read_text().split("=", 1)[1].strip()
    return run(["docker", "run", "--rm", "--network", NETWORK, "-v", f"{ca}:/ca.crt:ro", "-e", "AWS_ACCESS_KEY_ID=fbx-backup",
                "-e", f"AWS_SECRET_ACCESS_KEY={secret}", "-e", "AWS_REGION=us-west-2", "-e", "AWS_CA_BUNDLE=/ca.crt",
                "public.ecr.aws/aws-cli/aws-cli:2.22.0", "--endpoint-url", "https://dbbackup:9000", *args], env=env, check=check)


def archive_s3(env, *args, as_writer=False):
    if as_writer:
        credential = RIG / "hosts" / "primary" / "s3.env"
        who = HOST_USERS["primary"]
        secret = credential.read_text().strip().split("=", 1)[1]
    else:
        who = "fbx"
        secret = next(line.split("=", 1)[1] for line in (RIG / "s3" / "secrets" / "minio.env").read_text().splitlines()
                      if line.startswith("MINIO_ROOT_PASSWORD="))
    body = RIG / "object-lock-probe.bin"
    mount = ["-v", f"{body}:/object-lock-probe.bin:ro"] if body.exists() else []
    return run(["docker", "run", "--rm", "--network", NETWORK, *mount,
                "-e", f"AWS_ACCESS_KEY_ID={who}", "-e", f"AWS_SECRET_ACCESS_KEY={secret}",
                "-e", "AWS_REGION=us-east-1", "public.ecr.aws/aws-cli/aws-cli:2.22.0",
                "--endpoint-url", "http://minio:9000", "s3api", *args, "--bucket", ARCHIVE_BUCKET],
               env=env, check=False)


def s3_observation(answer, enforce_codes=()):
    if answer.returncode == 0:
        return {"exit": 0, "response": json.loads(answer.stdout) if answer.stdout.strip() else None,
                "enforced_by_minio": False}
    match = re.search(r"An error occurred \(([^)]+)\)", answer.stderr)
    return {"exit": answer.returncode, "error": answer.stderr.strip(),
            "enforced_by_minio": bool(match and match[1] in enforce_codes)}


def prove_archive_object_lock(env, checkpoint_key, segment_key):
    t = start()
    config = s3_observation(archive_s3(env, "get-object-lock-configuration"))
    default = (config.get("response") or {}).get("ObjectLockConfiguration", {})
    locked = default.get("ObjectLockEnabled") == "Enabled" and default.get("Rule", {}).get("DefaultRetention", {}).get("Mode") == "COMPLIANCE"
    evidence = {"bucket": ARCHIVE_BUCKET, "configuration": config, "objects": {}}
    config["enforced_by_minio"] = locked
    body = RIG / "object-lock-probe.bin"

    def head(key, *extra, **kwargs):
        return s3_observation(archive_s3(env, "head-object", "--key", key, *extra, **kwargs))

    try:
        for label, key in [("checkpoint", checkpoint_key), ("segment", segment_key)]:
            initial = head(key, as_writer=True)
            original = initial.get("response") or {}
            evidence["objects"][label] = observed = {"key": key, "before": initial}
            version = original.get("VersionId")
            retain_until = original.get("ObjectLockRetainUntilDate")
            if not locked or not version or original.get("ObjectLockMode") != "COMPLIANCE" or not retain_until:
                observed["unproven_until_aws"] = "the bucket configuration or existing compliance version could not be verified"
                continue
            if datetime.fromisoformat(retain_until).timestamp() <= now():
                observed["unproven_until_aws"] = "the existing version's retention has expired"
                continue
            data = records_mc(env, "cat", f"r/{ARCHIVE_BUCKET}/{key}").stdout.encode()
            body.write_bytes(data)
            checksum = base64.b64encode(hashlib.md5(data, usedforsecurity=False).digest()).decode()
            put = ("put-object", "--key", key, "--body", "/object-lock-probe.bin", "--content-md5", checksum,
                   "--object-lock-mode", "COMPLIANCE", "--object-lock-retain-until-date", retain_until)
            overwrite = s3_observation(archive_s3(env, *put, "--if-none-match", "*", as_writer=True),
                                       ("PreconditionFailed", "412"))
            after_overwrite = head(key, as_writer=True)
            overwrite["enforced_by_minio"] &= (after_overwrite.get("response") or {}).get("VersionId") == version
            delete = s3_observation(archive_s3(env, "delete-object", "--key", key, "--version-id", version),
                                    ("AccessDenied", "InvalidRequest"))
            after_delete = head(key, "--version-id", version)
            delete["enforced_by_minio"] &= (after_delete.get("response") or {}).get("VersionId") == version
            delete_key = s3_observation(archive_s3(env, "delete-object", "--key", key, as_writer=True), ("AccessDenied",))
            after_delete_key = head(key, as_writer=True)
            delete_key["enforced_by_minio"] &= (after_delete_key.get("response") or {}).get("VersionId") == version
            unconditional = s3_observation(archive_s3(env, *put, as_writer=True), ("AccessDenied", "PreconditionFailed"))
            after_unconditional = head(key, as_writer=True)
            unconditional["enforced_by_minio"] &= (after_unconditional.get("response") or {}).get("VersionId") == version
            observed.update(conditional_overwrite=overwrite, after_conditional_overwrite=after_overwrite,
                            delete_version=delete, after_delete_version=after_delete,
                            delete_key_as_writer=delete_key, after_delete_key=after_delete_key,
                            unconditional_overwrite=unconditional, after_unconditional_overwrite=after_unconditional)
    finally:
        body.unlink(missing_ok=True)
        unproven = [f"{label}.{action}" for label, observed in evidence["objects"].items()
                    for action in ("conditional_overwrite", "delete_version", "delete_key_as_writer", "unconditional_overwrite")
                    if not observed.get(action, {}).get("enforced_by_minio")]
        if not locked:
            unproven.insert(0, "bucket_configuration")
        evidence["unproven_until_aws"] = unproven
        (RIG / "evidence" / "object-lock.json").write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n")
    record("archive.object_lock", t, 0, unproven_until_aws=unproven)

def seal_env(env, state, host="primary"):
    values = dict(l.split("=", 1) for l in (RIG / "hosts" / host / "backup.env").read_text().splitlines() if "=" in l)
    return {**env, "AWS_ACCESS_KEY_ID": values["PGBACKREST_REPO1_S3_KEY"], "AWS_SECRET_ACCESS_KEY": values["PGBACKREST_REPO1_S3_KEY_SECRET"], "AWS_REGION": "us-west-2",
            "FBX_S3_ENDPOINT": f"https://127.0.0.1:{state['dbbackup_port']}", "FBX_S3_CA": str(RIG / "s3" / "certs" / "public.crt"),
            "AWS_CA_BUNDLE": str(RIG / "s3" / "certs" / "public.crt"), "FBX_POSTGRES_IMAGE": f"fbx-postgres:{TAG}"}


def phase_up():
    state = load()
    t = start()
    if RIG.exists() and any(p.name not in ("rehearsal.log",) for p in RIG.iterdir()):
        raise RuntimeError(f"{RIG} is not empty: run clean first")
    RIG.mkdir(parents=True, exist_ok=True)
    for d in ("owner", "s3/certs", "primary", "old-host", "restored", "keys", "evidence", "operator/invites", "hosts"):
        (RIG / d).mkdir(parents=True, exist_ok=True)
    run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "3", "-subj", "/CN=dbbackup",
         "-addext", "subjectAltName=DNS:dbbackup,IP:127.0.0.1", "-keyout", str(RIG / "s3/certs/private.key"),
         "-out", str(RIG / "s3/certs/public.crt")])
    os.chmod(RIG / "s3/certs/private.key", 0o644)
    (RIG / "s3/dbbackup.env").write_text(f"MINIO_ROOT_PASSWORD={secrets.token_hex(16)}\n")
    run([str(DEPLOY / "make-secrets.sh"), str(RIG / "primary" / "secrets")])
    (RIG / "primary" / "invites").mkdir()
    (RIG / "primary" / "invites" / "invites").write_text("")
    shutil.copytree(RIG / "primary" / "secrets", RIG / "s3" / "secrets")
    shutil.copytree(RIG / "primary" / "secrets", RIG / "old-host" / "secrets")
    env = stack_env(RIG / "primary" / "secrets", RIG / "primary" / "invites")
    record("rig.build", t, 0)
    t = start()
    compose(PRIMARY, env, "build", "--quiet", timeout=5400)
    run(["docker", "run", "--rm", "-v", f"{RIG / 'owner'}:/o", "--entrypoint", "sh", f"fbx-postgres:{TAG}", "-c",
         f"age-keygen -o /o/identity 2>/dev/null && age-keygen -y /o/identity > /o/recipients && chown {os.getuid()}:{os.getgid()} /o/identity /o/recipients"])
    record("rig.images", t, 0, postgres=run(["docker", "run", "--rm", "--entrypoint", "sh", f"fbx-postgres:{TAG}", "-c",
                                              "pgbackrest version; age --version"]).stdout.strip())
    t = start()
    run(["docker", "network", "create", NETWORK], check=False)
    run(["docker", "network", "create", BACKUP_NETWORK])
    s3env = stack_env(RIG / "s3" / "secrets", RIG / "primary" / "invites")
    s3_compose(s3env, "up", "-d", "--wait", "minio", "dbbackup")
    s3_compose(s3env, "run", "--rm", "storage")
    host_user(env, "primary")
    state["dbbackup_port"] = int(s3_compose(s3env, "port", "dbbackup", "9000").stdout.strip().rsplit(":", 1)[1])
    aws_cli(env, "s3api", "create-bucket", "--bucket", BACKUP_BUCKET, "--object-lock-enabled-for-bucket")
    aws_cli(env, "s3api", "put-object-lock-configuration", "--bucket", BACKUP_BUCKET, "--object-lock-configuration",
            '{"ObjectLockEnabled":"Enabled","Rule":{"DefaultRetention":{"Mode":"COMPLIANCE","Days":1}}}')
    backup_user(env, "primary")
    record("rig.s3", t, 0, dbbackup_port=state["dbbackup_port"])
    save(state)
    t = start()
    compose(PRIMARY, env, "up", "-d", "--wait", "--quiet-pull", "front", "mailpit", timeout=2400)
    record("primary.up", t, 0)
    t = start()
    r = run([str(DEPLOY / "database-backup.sh"), "full"], env={**env, "FBX_POSTGRES_CONTAINER": f"{PRIMARY}-postgres-1"}, timeout=3600)
    record("backup.full.1", t, 0, tail=r.stdout[-600:])


def make_user(stack, label, resting_base):
    user, error = pil.funded_user(stack, label, rest_order=False)
    if error:
        raise RuntimeError(error)
    c = user["client"]
    keys = []
    for _ in range(2):
        status, key = pil.v1(stack, c, "POST", "/v1/keys", {"scope": "trade", "ranges": []})
        if status != 200:
            raise RuntimeError(f"{label}'s key answered {status}: {key}")
        path = RIG / "keys" / f"{label}-{key['id'][:8]}.json"
        path.write_text(json.dumps({"account": user["account"], "id": key["id"], "scope": "trade", "secret": key["secret"]}))
        os.chmod(path, 0o600)
        keys.append(str(path))
    resting = []
    for n in range(2):
        cid = 900_000 + n
        deadline = now() + 120
        while True:
            status, answer = pil.v1(stack, c, "POST", "/v1/orders",
                                    {"client_id": cid, "side": "buy", "price": resting_base - 1000 * n, "lots": 1, "tif": "gtc"})
            if not (status == 503 and answer.get("code") == "resuming" and answer.get("outcome") == "not_applied" and now() < deadline):
                break
            time.sleep(2)
        if status != 200 or answer.get("reply") != "accepted":
            raise RuntimeError(f"{label}'s resting order answered {status}: {answer}")
        resting.append({"client_id": cid, "order": answer["order"], "watermark": answer.get("watermark")})
    return {"label": label, "address": user["address"], "password": user["password"], "secret": user["secret"],
            "step": user["step"], "identity": user["identity"], "account": user["account"], "keys": keys, "resting": resting}


def phase_seed():
    state = load()
    env = stack_env(RIG / "primary" / "secrets", RIG / "primary" / "invites")
    stack = stack_handle(PRIMARY, env, RIG / "primary" / "invites" / "invites")
    t = start()
    users = []
    state["resting_base"] = round(try_host.coinbase_ticks() * 0.95)
    for n in range(USERS):
        users.append(make_user(stack, f"u{n}", state["resting_base"]))
        say(f"user u{n} ready: account {users[-1]['account']}")
    revoked = []
    for user in users[:2]:
        c, status, _ = pil.password_login(stack, user["address"], user["password"])
        status, answer, user["step"] = pil.second_factor(c, user["secret"], user["step"])
        key_id = json.loads(Path(user["keys"][1]).read_text())["id"]
        status, answer = pil.v1(stack, c, "DELETE", f"/v1/keys/{key_id}")
        if status not in (200, 204):
            raise RuntimeError(f"revoking {key_id} answered {status}: {answer}")
        revoked.append(user["keys"].pop(1))
        status, _ = fbx_request.signed(stack.base, revoked[-1], "GET", "/v1/balance")
        if status != 401:
            raise RuntimeError(f"a revoked key still answers {status}")
    state.update({"users": users, "revoked": revoked})
    save(state)
    shutil.copy(RIG / "primary" / "invites" / "invites", RIG / "operator" / "invites" / "invites")
    record("seed", t, 0, users=len(users), keys=sum(len(u["keys"]) for u in users), revoked=len(revoked))
    t = start()
    r = run([str(DEPLOY / "recovery" / "seal-secrets.sh"), str(RIG / "primary" / "secrets"), str(RIG / "owner" / "recipients"),
             BACKUP_BUCKET], env=seal_env(env, state))
    record("backup.seal", t, 0, out=r.stdout.strip())


class Driver:
    def __init__(self, base, users, fast=False, batch=0):
        self.base, self.users, self.fast = base, users, fast
        self.batch = batch
        self.local = threading.local()
        self.context = ssl.create_default_context()
        self.lock = threading.Lock()
        self.acked = []
        self.failures = 0
        self.attempts = 0
        self.statuses = {}
        self.last_error = None
        self.last_refusal = None
        self.waited = 0.0
        self.stop = threading.Event()
        self.last_ok = None

    def worker(self, user, key, seed):
        rnd = random.Random(seed)
        cid = self.batch * 1_000_000_000_000 + seed * 10_000_000
        while not self.stop.is_set():
            cid += 1
            price = self.price + rnd.randint(-200, 200)
            side = rnd.choice(("buy", "sell"))
            tif = "ioc" if self.fast else rnd.choice(("ioc", "ioc", "ioc", "gtc"))
            body = json.dumps({"client_id": cid, "side": side, "price": price, "lots": 1, "tif": tif}).encode()
            started = now()
            try:
                status, answer = self.signed(key, "POST", "/v1/orders", body) if self.fast else fbx_request.signed(self.base, key, "POST", "/v1/orders", body)
            except Exception as e:
                status, answer = 0, str(e)
                self.last_error = repr(e)[:200]
            with self.lock:
                self.attempts += 1
                self.statuses[status] = self.statuses.get(status, 0) + 1
                self.waited += now() - started
                if status == 200 and isinstance(answer, dict) and answer.get("reply") == "accepted":
                    self.acked.append({"account": user["account"], "client_id": cid, "order": answer["order"],
                                       "gen": answer["watermark"]["gen"], "seq": answer["watermark"]["seq"], "sent": started, "at": now()})
                    self.last_ok = now()
                else:
                    if isinstance(answer, dict):
                        self.last_refusal = answer.get("code") or answer.get("reason")
                    if status not in (409, 429):
                        self.failures += 1
            if tif == "gtc" and status == 200 and isinstance(answer, dict) and answer.get("reply") == "accepted" and rnd.random() < 0.7:
                try:
                    if self.fast:
                        self.signed(key, "DELETE", f"/v1/orders/{answer['order']}", b"")
                    else:
                        fbx_request.signed(self.base, key, "DELETE", f"/v1/orders/{answer['order']}")
                except Exception:
                    pass
            if not self.fast:
                time.sleep(rnd.uniform(0.05, 0.25))
            elif not (status == 200 and isinstance(answer, dict) and answer.get("reply") == "accepted"):
                time.sleep(0.2)

    def signed(self, key, method, target, body):
        keys = self.__dict__.setdefault("keys", {})
        if key not in keys:
            keys[key] = fbx_request.read_key(key)
        key_id, secret = keys[key]
        now_us = time.time_ns() // 1000
        signature = fbx_request.sign(secret, self.generation, now_us // 1000, now_us, method, target, body)
        headers = {"fbx-key": key_id, "fbx-generation": self.generation, "fbx-timestamp": str(now_us // 1000),
                   "fbx-nonce": str(now_us), "fbx-signature": signature, "Content-Type": "application/json"}
        for attempt in (1, 2):
            conn = getattr(self.local, "conn", None)
            if conn is None:
                url = urllib.parse.urlsplit(self.base)
                if url.scheme == "https":
                    conn = http.client.HTTPSConnection(url.hostname, url.port or 443, timeout=30, context=self.context)
                else:
                    conn = http.client.HTTPConnection(url.hostname, url.port or 80, timeout=30)
                self.local.conn = conn
            try:
                conn.request(method, target, body=body or None, headers=headers)
                answer = conn.getresponse()
                data = answer.read()
                return answer.status, json.loads(data or b"null")
            except (http.client.HTTPException, OSError):
                conn.close()
                self.local.conn = None
                if attempt == 2:
                    raise

    def start(self, per_key=1):
        self.price = try_host.coinbase_ticks()
        self.generation = fbx_request.call(self.base, "GET", "/v1/markets")[1]["generation"]
        self.threads = []
        for n, user in enumerate(self.users):
            for m, key in enumerate(user["keys"]):
                for t in range(per_key):
                    th = threading.Thread(target=self.worker, args=(user, key, 1 + n * 10_000 + m * 1_000 + t), daemon=True)
                    th.start()
                    self.threads.append(th)


def journal_head():
    return int(run(["docker", "exec", f"{PRIMARY}-postgres-1", "psql", "-X", "-At", "-U", "postgres", "-d", "journal", "-c",
                    "SELECT coalesce(max(seq), 0) FROM journal"]).stdout.strip())


def growth_order_ids(book, resting):
    keep = {order["order"] for order in resting}
    return [order["id"] for order in book["orders"] if order["id"] not in keep]


def clear_growth_orders(stack, user):
    key = user["keys"][0]
    status, book = fbx_request.signed(stack.base, key, "GET", "/v1/orders/open")
    stop_unless(status == 200, f"{user['label']}'s open orders answered {status}")
    extra = growth_order_ids(book, user["resting"])
    for order in extra:
        fbx_request.signed(stack.base, key, "DELETE", f"/v1/orders/{order}")
    status, book = fbx_request.signed(stack.base, key, "GET", "/v1/orders/open")
    stop_unless(status == 200 and not growth_order_ids(book, user["resting"]),
                f"{user['label']} still has open growth orders")
    return len(extra)


def phase_grow():
    state = load()
    if not GROW_TO:
        say("no growth asked (FBX_RIG_GROW_TO unset)")
        return
    env = stack_env(RIG / "primary" / "secrets", RIG / "primary" / "invites")
    stack = stack_handle(PRIMARY, env, RIG / "primary" / "invites" / "invites")
    deadline = now() + 120
    market_status = 0
    while now() < deadline:
        try:
            market_status, _ = fbx_request.call(stack.base, "GET", "/v1/markets")
        except OSError:
            pass
        if market_status == 200:
            break
        time.sleep(2)
    stop_unless(market_status == 200, f"the primary did not become ready for growth: {market_status}")
    per_user = int(os.environ.get("FBX_RIG_GROW_KEYS_PER_USER", "16"))
    if "growth_keys" not in state:
        growth_keys = {}
        for user in state["users"]:
            c, status, who = signed_in(stack, user)
            stop_unless(status == 200 and who.get("authenticator_assurance_level") == "aal2",
                        f"{user['label']} could not reach aal2 to make growth keys: {status}")
            keys = []
            for _ in range(per_user):
                deadline = now() + 900
                while True:
                    status, key = pil.v1(stack, c, "POST", "/v1/keys", {"scope": "trade", "ranges": []})
                    if not (status == 429 and key.get("code") == "rate" and now() < deadline):
                        break
                    time.sleep(5)
                stop_unless(status == 200, f"{user['label']}'s growth key answered {status}")
                path = RIG / "keys" / f"grow-{user['label']}-{key['id'][:8]}.json"
                path.write_text(json.dumps({"account": user["account"], "id": key["id"], "scope": "trade", "secret": key["secret"]}))
                os.chmod(path, 0o600)
                keys.append(str(path))
            growth_keys[user["label"]] = keys
        state["growth_keys"] = growth_keys
    growers = [{**user, "keys": state["growth_keys"][user["label"]]} for user in state["users"]]
    if state.get("growth_batch"):
        with ThreadPoolExecutor(max_workers=len(state["users"])) as pool:
            cleared = sum(pool.map(lambda user: clear_growth_orders(stack, user), state["users"]))
        say(f"growth cleanup: cleared {cleared} open orders")
    state["growth_batch"] = state.get("growth_batch", 0) + 1
    save(state)
    driver = Driver(stack.base, growers, fast=True, batch=state["growth_batch"])
    t = start()
    first = journal_head()
    target = GROW_TO
    slice_seconds = int(os.environ.get("FBX_RIG_GROW_SLICE_S", "0"))
    deadline = t + slice_seconds if slice_seconds else float("inf")
    driver.start(per_key=1)
    last_report = now()
    while journal_head() < target and now() < deadline:
        time.sleep(15)
        if now() - last_report > 120:
            say(f"grow: journal head {journal_head()}, acked {len(driver.acked)}, answers {driver.statuses}, "
                f"mean wait {round(driver.waited / max(driver.attempts, 1), 3)} s, last error {driver.last_error}, "
                f"last refusal {driver.last_refusal}")
            last_report = now()
    driver.stop.set()
    for th in driver.threads:
        th.join(timeout=60)
    head = journal_head()
    with (RIG / "acked-grow.jsonl").open("a") as f:
        for ack in driver.acked:
            f.write(json.dumps(ack) + "\n")
    state["grown_to"] = head
    save(state)
    record("grow", t, 0, journal_from=first, journal_to=head, records_per_second=round((head - first) / (now() - t), 1),
           acked=len(driver.acked), failures=driver.failures, target=target)
    stop_unless(head > first or head >= target, "journal growth made no progress")


def phase_checkpoint():
    state = load()
    threshold = GROW_TO
    stop_unless(state.get("grown_to", 0) >= threshold, "finish growing the archive before refreshing its checkpoint")
    env = stack_env(RIG / "primary" / "secrets", RIG / "primary" / "invites")
    if GROW_TO:
        compose(PRIMARY, env, "stop", "front", "exchange")
        compose(PRIMARY, env, "up", "-d", "--wait", "front", "mailpit", timeout=2400)
    t = start()
    generation = postgres(PRIMARY, env, "journal", "SELECT encode(generation, 'hex') FROM journal ORDER BY seq DESC LIMIT 1")
    stop_unless(generation.returncode == 0 and re.fullmatch(r"[0-9a-f]{32}", generation.stdout.strip()),
                "the primary journal has no generation")
    prefix = f"r/fbx-journal/audit-checkpoints/{generation.stdout.strip()}/"
    checkpoint = {}
    while now() < t + 3600:
        listed = records_mc(env, "ls", "--json", prefix)
        keys = sorted(item["key"] for line in listed.stdout.splitlines()
                      if (item := json.loads(line)).get("status") == "success" and item.get("key"))
        if keys:
            checkpoint = json.loads(records_mc(env, "cat", prefix + keys[0]).stdout)
            if checkpoint["sequence"] >= threshold:
                break
        time.sleep(10)
    stop_unless(checkpoint and checkpoint["sequence"] >= threshold, "the primary audit did not publish a checkpoint for the grown history")
    state["growth_checkpoint"] = checkpoint["sequence"]
    save(state)
    (RIG / "evidence" / "archive-checkpoint.json").write_text(json.dumps(checkpoint) + "\n")
    record("grow.checkpoint", t, 0, checkpoint=checkpoint["sequence"], target=threshold)
    prove_archive_object_lock(env, f"audit-checkpoints/{generation.stdout.strip()}/{keys[0]}", checkpoint["segment"])


def phase_traffic_and_disaster():
    state = load()
    if GROW_TO:
        stop_unless(state.get("growth_checkpoint", 0) >= GROW_TO,
                    "finish archive growth and publish its checkpoint before the disaster")
    env = stack_env(RIG / "primary" / "secrets", RIG / "primary" / "invites")
    stack = stack_handle(PRIMARY, env, RIG / "primary" / "invites" / "invites")
    driver = Driver(stack.base, state["users"])
    t = start()
    driver.start()
    half = t + TRAFFIC_S / 2
    while now() < half:
        time.sleep(10)
    tb = start()
    r = run([str(DEPLOY / "database-backup.sh"), "diff"], env={**env, "FBX_POSTGRES_CONTAINER": f"{PRIMARY}-postgres-1"}, timeout=3600)
    record("backup.diff", tb, 0, tail=r.stdout[-400:])
    while now() < t + TRAFFIC_S:
        time.sleep(10)
    head = run(["docker", "exec", f"{PRIMARY}-postgres-1", "psql", "-X", "-At", "-U", "postgres", "-d", "journal", "-c",
                "SELECT max(seq) FROM journal"]).stdout.strip()
    record("traffic", t, 0, attempts=driver.attempts, acked=len(driver.acked), failures=driver.failures, journal_head=head)
    late_changes(state, env, stack)
    td = start()
    disaster_at = now()
    run(["docker", "compose", "-p", PRIMARY, *files(), "kill"], env=env, timeout=300)
    killed_at = now()
    driver.stop.set()
    for th in driver.threads:
        th.join(timeout=60)
    acked_before = [a for a in driver.acked if a["at"] <= killed_at]
    grown = RIG / "acked-grow.jsonl"
    if grown.exists():
        with grown.open() as f:
            acked_before = [json.loads(line) for line in f] + acked_before
    for user in state["users"]:
        for order in user["resting"]:
            acked_before.append({"account": user["account"], "client_id": order["client_id"], "order": order["order"], **order["watermark"]})
    late_user = state["late"]["user"]
    late_order = late_user["order"]
    acked_before.append({"account": late_user["account"], "client_id": 1, "order": late_order["order"], **late_order["watermark"]})
    run(["docker", "volume", "create", OLD_DISK])
    run(["docker", "run", "--rm", "-v", f"{PRIMARY}_postgres:/from:ro", "-v", f"{OLD_DISK}:/to", "alpine", "sh", "-c", "cp -a /from/. /to/"])
    compose(PRIMARY, env, "down", "-v", "--remove-orphans", timeout=600)
    shutil.rmtree(RIG / "primary" / "secrets")
    left = run(["docker", "volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={PRIMARY}"]).stdout.split()
    (RIG / "evidence" / "acked.json").write_text(json.dumps(acked_before))
    last = max(acked_before, key=lambda a: a["seq"]) if acked_before else None
    state.update({"disaster_at": disaster_at, "killed_at": killed_at, "last_acked": last, "acked_count": len(acked_before)})
    save(state)
    secrets_left = (RIG / "primary" / "secrets").exists()
    record("disaster", td, int(bool(left or secrets_left)), disaster_at=utc(disaster_at), killed_at=utc(killed_at), volumes_left=left,
           secrets_left=secrets_left, acked=len(acked_before), last_acked_seq=last and last["seq"],
           old_host_disk_kept_for_the_fence_variant=OLD_DISK)
    stop_unless(not left and not secrets_left, "the primary still has volumes or secrets")


def signed_in(stack, user):
    c, status, _ = pil.password_login(stack, user["address"], user["password"])
    status, who, user["step"] = pil.second_factor(c, user["secret"], user["step"])
    return c, status, who


def late_changes(state, env, stack):
    users = {u["label"]: u for u in state["users"]}
    sessions = {}
    for label in ("u2", "u3", "u4"):
        c, status, who = signed_in(stack, users[label])
        if status != 200 or who.get("authenticator_assurance_level") != "aal2":
            raise RuntimeError(f"{label} could not reach aal2 before the late changes: {status}")
        sessions[label] = c
        if label == "u2":
            state["pre_disaster_session"] = {"id": who["id"], "cookies": {ck.name: ck.value for ck in c.jar}}
    t = start()
    pg = lambda sql: run(["docker", "exec", f"{PRIMARY}-postgres-1", "psql", "-X", "-At", "-U", "postgres", "-c", sql]).stdout.strip()
    switched = pg("SELECT pg_walfile_name(pg_switch_wal())")
    deadline = now() + 60
    while now() < deadline and pg("SELECT coalesce(last_archived_wal, '') FROM pg_stat_archiver") < switched:
        time.sleep(1)
    archived = pg("SELECT coalesce(last_archived_wal, '') FROM pg_stat_archiver")
    window_from = now()
    late = {"switched_wal": switched, "archived_wal": archived, "window_from": utc(window_from)}
    address = f"late-{secrets.token_hex(4)}@example.test"
    k_invites = [RIG / "primary" / "invites" / "invites", RIG / "operator" / "invites" / "invites"]
    for path in k_invites:
        with path.open("a") as f:
            f.write(address + "\n")
    password = secrets.token_urlsafe(18)
    c = pil.register(stack, address, password)
    if c is None:
        raise RuntimeError("the late user could not register")
    c, status, _ = pil.password_login(stack, address, password)
    secret, step = pil.enrol(c, 0)
    if secret is None:
        raise RuntimeError(f"the late user could not enrol TOTP: {step}")
    status, session = pil.v1(stack, c, "GET", "/v1/session")
    late_account = session.get("account") if isinstance(session, dict) else None
    pil.v1(stack, c, "POST", "/v1/faucet")
    status, answer = pil.v1(stack, c, "POST", "/v1/orders", {"client_id": 1, "side": "buy", "price": state["resting_base"] - 7000, "lots": 1, "tif": "gtc"})
    late["user"] = {"address": address, "password": password, "secret": secret, "step": step, "account": late_account,
                    "order_status": status, "order": answer if isinstance(answer, dict) else str(answer)}
    status, key = pil.v1(stack, sessions["u2"], "POST", "/v1/keys", {"scope": "trade", "ranges": []})
    path = RIG / "keys" / "u2-late.json"
    path.write_text(json.dumps({"account": users["u2"]["account"], "id": key.get("id"), "scope": "trade", "secret": key.get("secret")}))
    os.chmod(path, 0o600)
    late["new_key"] = {"user": "u2", "status": status, "path": str(path), "works_before": fbx_request.signed(stack.base, str(path), "GET", "/v1/balance")[0]}
    revoked = users["u3"]["keys"][1]
    key_id = json.loads(Path(revoked).read_text())["id"]
    status, _ = pil.v1(stack, sessions["u3"], "DELETE", f"/v1/keys/{key_id}")
    late["revoked_key"] = {"user": "u3", "status": status, "path": revoked, "refused_before": fbx_request.signed(stack.base, revoked, "GET", "/v1/balance")[0]}
    new_password = secrets.token_urlsafe(18)
    flow = pil.k.start(sessions["u4"], "settings")
    status, answer = pil.k.submit(sessions["u4"], "settings", flow, {"method": "password", "password": new_password})
    late["password_change"] = {"user": "u4", "status": status, "state": answer.get("state") if isinstance(answer, dict) else None,
                               "new_password": new_password}
    late["window_to"] = utc(now())
    late["window_seconds"] = round(now() - window_from, 1)
    state["late"] = late
    save(state)
    ok = (late["user"]["order_status"] == 200 and late["new_key"]["works_before"] == 200 and late["revoked_key"]["refused_before"] == 401
          and late["password_change"]["state"] == "success" and late["window_seconds"] < 55 and archived >= switched)
    record("late.changes", t, 0 if ok else 1, **{k_: v for k_, v in late.items() if k_ not in ("user", "password_change")},
           password_change={k_: v for k_, v in late["password_change"].items() if k_ != "new_password"},
           late_user_account=late_account, late_order_status=late["user"]["order_status"])
    if not ok:
        raise RuntimeError("the late changes did not all happen inside the loss window")


def records_mc(env, *args, check=True, stdin=None):
    secret = [l.split("=", 1)[1] for l in (RIG / "s3" / "secrets" / "minio.env").read_text().splitlines() if l.startswith("MINIO_ROOT_PASSWORD=")][0]
    return run(["docker", "run", "--rm", "-i", "--network", NETWORK, "-e", f"MC_HOST_r=http://fbx:{secret}@minio:9000", "--entrypoint", "mc",
                f"fbx-minio:{TAG}", *args], env=env, check=check, stdin=stdin)


def archive_lines(env):
    out = RIG / "evidence" / "archive"
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    run(["docker", "run", "--rm", "--network", NETWORK, "-u", f"{os.getuid()}:{os.getgid()}", "-v", f"{out}:/out", "-e",
         "MC_CONFIG_DIR=/tmp/mc", "-e", "MC_HOST_r=http://fbx:" + [l.split("=", 1)[1] for l in (RIG / "s3" / "secrets" / "minio.env").read_text().splitlines()
                                                                 if l.startswith("MINIO_ROOT_PASSWORD=")][0] + "@minio:9000",
         "--entrypoint", "mc", f"fbx-minio:{TAG}", "mirror", "--quiet", "r/fbx-journal", "/out"], env=env, timeout=3600)
    items = []
    for path in sorted(p for p in out.rglob("*") if p.is_file() and re.fullmatch(r"[0-9a-f]{32}", p.parent.name) and "snapshots" not in p.parts):
        lines = path.read_text().rstrip("\n").split("\n")[:-1]
        for line in lines:
            items.append(line)
    items.sort(key=lambda line: json.loads(line)["seq"])
    return items


NOT_FOR_LIVE_JOURNALS = {"a seal's commitment is one of the published fbx-seal-v3 vectors' C (record format 1, section 7)"}


def oracle(items):
    import hashlib
    import journal_lines as jl
    journal = jl.Journal("archive")
    fails, names = 0, {}
    for line in items:
        record = json.loads(line)
        item = {"line": line, "hash": hashlib.sha256(line.encode()).hexdigest()}
        checks = jl.journal_checks(journal, record, item)
        journal.hashes[(record.get("gen"), record.get("seq"))] = item["hash"]
        journal.records[(record.get("gen"), record.get("seq"))] = record
        journal.tail = (record.get("gen"), record.get("seq"))
        journal.replay.chain = None
        for name, ok in checks.items():
            if not ok and name not in NOT_FOR_LIVE_JOURNALS:
                fails += 1
                names[name] = names.get(name, 0) + 1
    return fails, names


def balances_at(items, seq):
    balances = {}
    for line in items:
        record = json.loads(line)
        if record["seq"] > seq:
            break
        if record["kind"] == "balance":
            balances[(record["account"], record["body"]["asset"])] = record["body"]
    return balances


def restored_env():
    return stack_env(RIG / "restored" / "secrets", RIG / "operator" / "invites", "restored")


def compose_text(project):
    return " ".join(["-p", project, *files()])


def postgres(project, env, database, statement):
    return compose(project, env, "exec", "-T", "postgres", "psql", "-X", "-At", "-v", "ON_ERROR_STOP=1",
                   "-U", "postgres", "-d", database, "-c", statement, check=False)


def verify_r1(user_info):
    stop_unless(re.search(r"^[ \t]*status:[ \t]+disabled[ \t]*$", user_info, re.M | re.I),
                f"R1: an old host user is not disabled: {user_info[-200:]}")


def verify_full_walk(rc, stdout):
    end = re.search(r"^end: (\S+) (\S+)$", stdout, re.M)
    stop_unless(rc == 0 and end and re.search(r"^stop: end$", stdout, re.M) and re.search(r", 0 not on the chain$", stdout, re.M)
                and not re.search(r"^not on the chain: ", stdout, re.M),
                f"R12: the archive walk did not end cleanly (exit {rc}): {stdout[-300:]}")
    return f"{end.group(1)}:{end.group(2)}"


def verify_r2(rc, result, expected_head):
    head = result.get("head")
    records = result.get("records")
    segments = result.get("segments")
    limit = result.get("limit")
    stop_unless(rc == 0 and head and (expected_head is None or head == expected_head)
                and all(isinstance(n, int) for n in (records, segments, limit))
                and 0 <= segments <= records <= limit == 350_000,
                f"R2: verification failed or disagreed with R7 (exit {rc}): {result}")


def recovery_verify(project, env, artifact, expected_head=None):
    outcome = compose(project, env, "run", "--rm", "--no-deps", "-T", "exchange", "restore", "verify",
                      check=False, timeout=3600)
    (RIG / "evidence" / artifact).write_text(outcome.stdout)
    result = json.loads(outcome.stdout.strip().splitlines()[-1]) if outcome.stdout.strip() else {}
    if outcome.returncode != 0:
        say(outcome.stderr[-500:])
    verify_r2(outcome.returncode, result, expected_head)
    return result


def verify_r3(volumes, invites_from):
    stop_unless(not volumes, f"R3: the new stack already has volumes {volumes}")
    stop_unless("operator" in str(invites_from), f"R3: the invite list does not come from the operator's copy: {invites_from}")


def verify_r4(rc, stdout, master_key_present):
    stop_unless(rc == 0 and "unsealed secrets/" in stdout and master_key_present, f"R4: unseal failed (exit {rc}): {stdout[-300:]}")


def verify_r5(rc, said):
    stop_unless(rc == 0 and "restore command end: completed successfully" in said and "restored into" in said,
                f"R5: the database restore did not report success (exit {rc}): {said[-300:]}")


def verify_r6(in_recovery, head_rc, head):
    stop_unless(in_recovery == "f" and head_rc == 0 and head.isdigit(),
                f"R6: PostgreSQL is in recovery ({in_recovery}) or the restored cluster holds no journal ({head_rc} {head!r})")


def verify_r7(rc, head, h_archive):
    stop_unless(rc == 0 and head is not None and head == h_archive,
                f"R7: catch-up exit {rc}, head {head} is not the archive's {h_archive}")


def verify_r7b(suspended_rc, suspended, sessions_rc, sessions):
    count = suspended.get("suspended")
    stop_unless(suspended_rc == 0 and isinstance(count, int) and count >= 0, "R8: key suspension failed")
    stop_unless(sessions_rc == 0 and sessions == "0", "R8: sessions were not all ended")


def verify_r10(rc, stdout, seal_rc):
    stop_unless(rc == 0 and "backup command end: completed successfully" in stdout and seal_rc == 0,
                f"R10: backup {rc} or seal {seal_rc} failed")


def verify_r8(rc, stdout, lost_expected):
    lost = sorted(re.findall(r"^lost-owner (\S+) ", stdout, re.M))
    stop_unless(rc == 0 and re.search(r"^PASS ", stdout, re.M), f"R8: prove-accounts refused (exit {rc}): {stdout[-400:]}")
    stop_unless(lost == sorted(lost_expected), f"R8: lost owners {lost}, expected exactly {sorted(lost_expected)}")


def verify_r9a(status, answer):
    stop_unless(status == 200 and isinstance(answer, dict) and answer.get("reply") == "accepted",
                f"R9: the first new order was not accepted: {status} {str(answer)[:200]}")


def verify_r9(raw, expected):
    wrong = {k_: (raw.get(k_), v) for k_, v in expected.items() if raw.get(k_) not in (v if isinstance(v, tuple) else (v,))}
    stop_unless(not wrong, f"R9: answers differ from the runbook's expectations: {wrong}")


def verify_r9b(archived):
    stop_unless(archived, "R9: the first new order is not in an archived segment")


def verify_p(problems):
    stop_unless(not problems, f"proofs: {problems}")


def restore_steps(steps):
    for name, step in steps:
        t = start()
        try:
            extra = step() or {}
        except Exception as e:
            record(name, t, 1, stop_line=str(e))
            raise SystemExit(f"STOP at {name}: {e}")
        record(name, t, 0, **extra)


def wait_for_recovery_ready(base, generation, deadline):
    for target, expected in (("/v1/markets", 200), ("/auth/sessions/whoami", 401)):
        while (remaining := deadline - time.monotonic()) > 0:
            try:
                status, body = fbx_request.call(base, "GET", target, timeout=min(2, remaining))
            except (OSError, http.client.HTTPException):
                status, body = 0, None
            if status == expected:
                if target == "/v1/markets":
                    stop_unless(body.get("generation") == generation, "R9: markets reports another generation")
                break
            stop_unless(status in (0, 502, 503), f"R9: readiness {target} returned {status}")
            time.sleep(min(0.25, max(0, deadline - time.monotonic())))
        else:
            raise StopLine(f"R9: {target} did not become ready within the stack startup budget")


def recovery_read(label, request):
    deadline = time.monotonic() + 30
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            return request(min(2, remaining))
        except (OSError, http.client.HTTPException):
            time.sleep(min(0.25, max(0, deadline - time.monotonic())))
    raise StopLine(f"R9: {label} did not answer within 30 seconds")


def old_session_status(auth, cookies):
    session = pil.k.Client(auth)
    for name, value in cookies.items():
        session.jar.set_cookie(http.cookiejar.Cookie(
            version=0, name=name, value=value, port=None, port_specified=False, domain="127.0.0.1",
            domain_specified=False, domain_initial_dot=False, path="/", path_specified=True,
            secure=False, expires=None, discard=False, comment=None, comment_url=None, rest={}))
    return recovery_read("old session", lambda timeout: session.call("GET", "/sessions/whoami", timeout=timeout)[0])


def phase_restore():
    state = load()
    env = restored_env()
    ctx = {}

    def r1():
        records_mc(env, "admin", "user", "disable", "r", HOST_USERS["primary"])
        dbbackup_mc(env, f"mc --insecure admin user disable b {BACKUP_USERS['primary']} >/dev/null")
        records_info = records_mc(env, "admin", "user", "info", "r", HOST_USERS["primary"]).stdout
        backup_info = dbbackup_mc(env, f"mc --insecure admin user info b {BACKUP_USERS['primary']}").stdout
        (RIG / "evidence" / "R1-fenced-users.txt").write_text(records_info + "\n" + backup_info)
        verify_r1(records_info)
        verify_r1(backup_info)
        state["fence_at"] = now()
        save(state)
        return {"records_user": HOST_USERS["primary"], "backup_user": BACKUP_USERS["primary"]}

    def r3():
        host_user(env, "restored")
        backup_user(env, "restored")
        volumes = run(["docker", "volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={RESTORED}"]).stdout.split()
        verify_r3(volumes, env["FBX_INVITES_DIR"])
        return {"volumes": volumes, "invites": env["FBX_INVITES_DIR"], "host_user": HOST_USERS["restored"]}

    def r2():
        result = recovery_verify(RESTORED, env, "R7-restore.json", ctx["h_archive"])
        if GROW_TO:
            checkpoint = result.get("checkpoint")
            stop_unless(checkpoint and int(checkpoint.split(":")[1]) >= GROW_TO,
                        "R7: recovery did not use the grown archive checkpoint")
        return result

    def r4():
        if (RIG / "restored" / "secrets").exists():
            raise StopLine("R4: restored secrets already exist")
        r = run([str(DEPLOY / "recovery" / "unseal-secrets.sh"), BACKUP_BUCKET, "newest", str(RIG / "owner" / "identity"),
                 str(RIG / "restored" / "secrets")], env=seal_env(env, state, "restored"), check=False)
        verify_r4(r.returncode, r.stdout, (RIG / "restored" / "secrets" / "master_key").exists())
        return {"out": r.stdout.strip()[-300:]}

    def r5():
        r = run([str(DEPLOY / "recovery" / "restore-database.sh"), "newest"], env={**env, "FBX_COMPOSE": compose_text(RESTORED)},
                check=False, timeout=7200)
        verify_r5(r.returncode, r.stdout + r.stderr)
        return {"out": (r.stdout + r.stderr).strip()[-300:]}

    def r6():
        compose(RESTORED, env, "up", "-d", "postgres", timeout=1800)
        deadline = now() + 600
        while now() < deadline:
            r = compose(RESTORED, env, "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-c", "SELECT pg_is_in_recovery()", check=False)
            if r.stdout.strip() == "f":
                break
            time.sleep(2)
        held = compose(RESTORED, env, "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-d", "journal", "-c",
                       "SELECT max(seq) FROM journal", check=False)
        verify_r6(r.stdout.strip(), held.returncode, held.stdout.strip())
        ctx["cut"] = state["database_cut"] = int(held.stdout.strip())
        save(state)
        return {"in_recovery": r.stdout.strip(), "journal_head": held.stdout.strip()}

    def r7():
        compose(RESTORED, env, "run", "--rm", "install", timeout=1800)
        check = compose(RESTORED, env, "run", "--rm", "--no-deps", "-T", "exchange", "restore", "check", check=False, timeout=3600)
        stop_unless(check.returncode in (0, 3), f"R7: initial check returned {check.returncode}")
        catch = compose(RESTORED, env, "run", "--rm", "--no-deps", "-T", "exchange", "restore", "catch-up", check=False, timeout=7200)
        after = json.loads(catch.stdout.strip().splitlines()[-1]) if catch.stdout.strip() else {}
        again = compose(RESTORED, env, "run", "--rm", "--no-deps", "-T", "exchange", "restore", "check", check=False, timeout=3600)
        level = json.loads(again.stdout.strip().splitlines()[-1]) if again.stdout.strip() else {}
        state["restored_head"] = after.get("head")
        ctx["h_archive"] = state["h_archive"] = level.get("head") if again.returncode == 0 and level.get("state") == "level" else None
        save(state)
        verify_r7(catch.returncode, after.get("head"), ctx["h_archive"])
        return {"check_rc": check.returncode, "check": check.stdout.strip()[-300:], "catch_up": catch.stdout.strip()[-300:],
                "level_after": again.stdout.strip()[-300:], "h_archive": ctx["h_archive"],
                "appended": len(after.get("added") or [])}

    def r7b():
        suspend = compose(RESTORED, env, "run", "--rm", "--no-deps", "-T", "exchange", "restore", "suspend-keys", check=False, timeout=600)
        said = json.loads(suspend.stdout.strip().splitlines()[-1]) if suspend.returncode == 0 and suspend.stdout.strip() else {}
        verify_r7b(suspend.returncode, said, 0, "0")
        session_id = state["pre_disaster_session"]["id"]
        stop_unless(re.fullmatch(r"[a-f0-9-]{36}", session_id), "R7b: the old session ID is invalid")
        existing = postgres(RESTORED, env, "kratos", f"SELECT count(*) FROM sessions WHERE id = '{session_id}'")
        stop_unless(existing.returncode == 0 and existing.stdout.strip() == "1", "R7b: the test session was absent before truncation")
        ended = postgres(RESTORED, env, "kratos", "TRUNCATE sessions CASCADE; SELECT count(*) FROM sessions")
        sessions = ended.stdout.strip().splitlines()[-1] if ended.stdout.strip() else None
        verify_r7b(suspend.returncode, said, ended.returncode, sessions)
        return {"suspend": said, "sessions_left": int(sessions), "old_session_restored": True}


    def r8():
        proof = run([str(DEPLOY / "recovery" / "prove-accounts.sh"), "--cut", str(ctx["cut"])],
                    env={**env, "FBX_COMPOSE": compose_text(RESTORED)}, check=False, timeout=1800)
        (RIG / "evidence" / "R8-prove-accounts.txt").write_text(proof.stdout + proof.stderr)
        owners = {}
        for line in proof.stdout.splitlines():
            parts = line.split()
            if parts[:1] == ["account"] and len(parts) >= 6:
                owners[parts[1]] = {"identity": parts[3], "kratos": parts[5], "balances": parts[7:]}
        state["r8_owners"] = owners
        save(state)
        expected = {u["account"]: u["identity"] for u in state["users"]}
        wrong = [a for a, i in expected.items() if owners.get(a, {}).get("identity") != i or owners.get(a, {}).get("kratos") != "yes"]
        verify_r8(proof.returncode, proof.stdout, [state["late"]["user"]["account"]])
        stop_unless(not wrong, f"R8: accounts whose owner is not the one recorded before the disaster: {wrong}")
        return {"accounts": len(owners), "lost_owners": re.findall(r"^lost-owner (\S+) ", proof.stdout, re.M), "tail": proof.stdout.strip()[-300:]}

    restore_steps([("R1.fence", r1), ("R2.new_stack", r3), ("R3.unseal", r4), ("R4.restore_database", r5),
                   ("R5.postgres", r6), ("R6.catch_up", r7)])
    if CORRUPT_PREFIX:
        restore_steps([("plant.archive_prefix", lambda: plant_archive_prefix(env, state))])
    restore_steps([("R7.verify_checkpoint", r2), ("R8.keys_and_sessions", r7b), ("R8.prove", r8)])
    if CORRUPT_PREFIX:
        prove_corrupt_prefix_stops_rails(env, state)
    else:
        restore_serving(state, env)


def restored_operator_env(env):
    from page_e2e import custody_certificates

    directory = RIG / "restored" / "operator"
    directory.mkdir(mode=0o700)
    spki = custody_certificates(directory)
    os.mkfifo(directory / "audit", 0o600)
    return {**env, "FBX_RIG_OPERATOR_DIR": str(directory), "FBX_RIG_OPERATOR_SPKI": spki["operator"]}


def require_pending_resume_refusal(status, answer):
    stop_unless(status == 409 and answer == {
        "code": "refused",
        "reason": "the rail stays paused until this exchange finishes checking the archive from the beginning",
    }, f"R13: the restored writer did not refuse the early resume for a pending startup audit ({status} {answer})")


def verify_writer_early_resume(env):
    directory = Path(env["FBX_RIG_OPERATOR_DIR"])
    port = published(RESTORED, env, "exchange", 9444, extra=(HERE / "operator.compose.yaml",))
    tls = ssl.create_default_context(cafile=directory / "ca.pem")
    tls.load_cert_chain(directory / "operator.pem", directory / "operator.key")
    fixture = ROOT / "crates" / "fbx-journal" / "tests" / "record_lines_mainnet.json"
    lines = json.loads(fixture.read_text())["journals"][0]["lines"]
    records = [json.loads(item["line"]) for item in lines]
    recovery = next(i for i, record in enumerate(records) if record["kind"] == "region_loss_recovery")
    resume = next(record["body"] for record in records[recovery:] if record["kind"] == "rail_resumed")

    def post(timeout):
        client = http.client.HTTPSConnection("127.0.0.1", port, timeout=timeout, context=tls)
        try:
            client.request("POST", "/operator/v1/rail_resume", json.dumps(resume), {"Content-Type": "application/json"})
            answer = client.getresponse()
            return answer.status, json.loads(answer.read() or b"null")
        finally:
            client.close()

    held = recovery_read("the restored archive audit hook", lambda _: os.open(directory / "audit", os.O_WRONLY | os.O_NONBLOCK))
    try:
        status, answer = recovery_read("the restored operator rail resume", post)
        evidence = {"exchange": RESTORED, "rail": resume["rail"], "audit": "held before start", "status": status, "answer": answer}
        (RIG / "evidence" / "R13-writer-early-resume.txt").write_text(json.dumps(evidence, indent=2) + "\n")
        require_pending_resume_refusal(status, answer)
        return evidence
    finally:
        os.close(held)


def restore_serving(state, env):
    ctx = {"cut": state["database_cut"], "h_archive": state["h_archive"]}
    env = restored_operator_env(env)

    def r9a():
        stack = ctx["stack"]
        body = json.dumps({"client_id": 777_000_001, "side": "buy", "price": state["resting_base"] - 5000, "lots": 1, "tif": "gtc"}).encode()
        status, answer = fbx_request.signed(stack.base, state["users"][0]["keys"][0], "POST", "/v1/orders", body)
        state["first_new"] = {"status": status, **(answer if isinstance(answer, dict) else {"raw": str(answer)}), "at": now()}
        save(state)
        verify_r9a(status, answer)
        return {"answer": state["first_new"]}

    def r9():
        startup_seconds = 2400
        starting = time.monotonic()
        compose(RESTORED, env, "up", "-d", "--wait", "front", "mailpit",
                extra=(HERE / "operator.compose.yaml",), timeout=startup_seconds)
        stack = ctx["stack"] = stack_handle(RESTORED, env, RIG / "operator" / "invites" / "invites")
        generation, _, _ = ctx["h_archive"].split(":")
        wait_for_recovery_ready(stack.base, generation, starting + startup_seconds)
        ready_seconds = round(time.monotonic() - starting, 1)
        restore_steps([("R13.writer_early_resume_refused", lambda: verify_writer_early_resume(env))])
        raw = {}
        served = ctx["served"] = {}
        late = state["late"]
        users = {u["label"]: u for u in state["users"]}
        raw["a session from before the disaster"] = old_session_status(stack.auth, state["pre_disaster_session"]["cookies"])
        expected = {"a session from before the disaster": 401}
        all_keys = [key for user in state["users"] for key in user["keys"] + state.get("growth_keys", {}).get(user["label"], [])]
        for key in all_keys:
            label = f"key {Path(key).stem} before its owner confirms"
            raw[label] = recovery_read(label, lambda timeout: fbx_request.signed(
                stack.base, key, "GET", "/v1/balance", generation=generation, timeout=timeout)[0])
            expected[label] = 401
        (RIG / "evidence" / "r9-raw.json").write_text(json.dumps(raw, indent=1, sort_keys=True))
        verify_r9(raw, expected)
        revoked = late["revoked_key"]["path"]
        revoked_id = json.loads(Path(revoked).read_text())["id"]
        password_only, _, _ = pil.password_login(stack, users["u3"]["address"], users["u3"]["password"])
        password_client = pil.k.Client(stack.base, password_only.jar)
        refused_status, refused_body = password_client.call("POST", f"/v1/keys/{revoked_id}/confirm")
        raw["password-only confirmation"] = [refused_status, refused_body.get("code")]
        for user in state["users"]:
            c, status, who = signed_in(stack, user)
            raw[f"sign_in {user['label']}"] = who.get("authenticator_assurance_level") if status == 200 else status
            if user["label"] == "u0":
                raw["another owner cannot re-enable u3's key"] = pil.v1(stack, c, "POST", f"/v1/keys/{revoked_id}/confirm")[0]
            if user["label"] == "u3":
                listing_status, listing = pil.v1(stack, c, "GET", "/v1/keys")
                raw["late revoked key appears suspended for its owner"] = next((key["state"] for key in listing["keys"] if key["id"] == revoked_id), None) if listing_status == 200 else listing_status
                raw["owner revokes the suspended key"] = pil.v1(stack, c, "DELETE", f"/v1/keys/{revoked_id}")[0]
                raw["late revoked key after owner revokes it"] = fbx_request.signed(stack.base, revoked, "GET", "/v1/balance")[0]
            for key in user["keys"]:
                if key == revoked:
                    continue
                key_id = json.loads(Path(key).read_text())["id"]
                raw[f"key {Path(key).stem} confirmed by its owner"] = pil.v1(stack, c, "POST", f"/v1/keys/{key_id}/confirm")[0]
                raw[f"key {Path(key).stem} after"] = fbx_request.signed(stack.base, key, "GET", "/v1/balance")[0]
            order_status, open_orders = fbx_request.signed(stack.base, user["keys"][0], "GET", "/v1/orders/open")
            balance_status, balance = fbx_request.signed(stack.base, user["keys"][0], "GET", "/v1/balance")
            served[user["account"]] = {"open": open_orders, "balance": balance}
            (RIG / "evidence" / f"served-{user['label']}.json").write_text(json.dumps(served[user["account"]], sort_keys=True))
            raw[f"open_orders {user['label']}"] = order_status
            raw[f"balance {user['label']}"] = balance_status
            ids = {o.get("id") for o in (open_orders.get("orders") or [])} if order_status == 200 else set()
            raw[f"resting {user['label']}"] = sum(1 for r in user["resting"] if r["order"] in ids)
        for key in state["revoked"]:
            raw[f"revoked before the window {Path(key).stem}"] = fbx_request.signed(stack.base, key, "GET", "/v1/balance")[0]
        raw["late user signs in"] = pil.password_login(stack, late["user"]["address"], late["user"]["password"])[1]
        raw["late new key (u2)"] = fbx_request.signed(stack.base, late["new_key"]["path"], "GET", "/v1/balance")[0]
        c, status, who = signed_in(stack, users["u4"])
        raw["u4 old password"] = who.get("authenticator_assurance_level") if status == 200 else status
        raw["u4 new password"] = pil.password_login(stack, users["u4"]["address"], late["password_change"]["new_password"])[1]
        (RIG / "evidence" / "r9-raw.json").write_text(json.dumps(raw, indent=1, sort_keys=True))
        kept = [k_ for u in state["users"] for k_ in u["keys"] if k_ != late["revoked_key"]["path"]]
        expected.update({f"sign_in {u['label']}": "aal2" for u in state["users"]})
        expected.update({f"{endpoint} {u['label']}": 200 for u in state["users"] for endpoint in ("open_orders", "balance")})
        expected.update({f"key {Path(k_).stem} confirmed by its owner": (200, 204) for k_ in kept})
        expected.update({f"key {Path(k_).stem} after": 200 for k_ in kept})
        expected.update({f"resting {u['label']}": len(u["resting"]) for u in state["users"]})
        expected.update({f"revoked before the window {Path(k_).stem}": 401 for k_ in state["revoked"]})
        expected.update({"late user signs in": 400, "late new key (u2)": 401, "owner revokes the suspended key": (200, 204),
                         "late revoked key appears suspended for its owner": "suspended", "late revoked key after owner revokes it": 401,
                         "another owner cannot re-enable u3's key": 404, "password-only confirmation": [403, "aal"],
                         "u4 old password": "aal2", "u4 new password": 400})
        verify_r9(raw, expected)
        return {"answers": len(raw), "ready_seconds": ready_seconds}

    def r9b():
        mark = state["first_new"].get("watermark") or {}
        archived, holder = False, None
        deadline = now() + 60
        while now() < deadline and not archived and mark:
            segment = postgres(RESTORED, env, "journal", f"SELECT first FROM segment WHERE first <= {int(mark['seq'])} ORDER BY first DESC LIMIT 1")
            first = segment.stdout.strip()
            if segment.returncode == 0 and first.isdigit():
                holder = f"{mark['gen']}/{int(first):020d}"
                archived_segment = records_mc(env, "cat", f"r/fbx-journal/{holder}", check=False)
                if archived_segment.returncode == 0:
                    archived = any(record["seq"] == mark["seq"] and record["kind"] == "order_accepted"
                                   and record["account"] == state["users"][0]["account"]
                                   for record in map(json.loads, archived_segment.stdout.splitlines()[:-1]))
            if not archived:
                time.sleep(2)
        verify_r9b(archived)
        return {"segment": holder, "order_watermark": mark}

    def proofs():
        import hashlib
        items = archive_lines(env)
        h_archive = ctx["h_archive"]
        cut = [l for l in items if json.loads(l)["seq"] <= int(h_archive.split(":")[1])]
        copied = f"{json.loads(cut[-1])['gen']}:{json.loads(cut[-1])['seq']}:{hashlib.sha256(cut[-1].encode()).hexdigest()}" if cut else None
        fails, names = oracle(cut)
        acked = json.loads((RIG / "evidence" / "acked.json").read_text())
        head_seq = int(state["restored_head"].split(":")[1])
        by_seq = {json.loads(l)["seq"]: json.loads(l) for l in cut}
        missing = [a for a in acked if a["seq"] > head_seq]
        unmatched = [a for a in acked if by_seq.get(a["seq"]) is None or by_seq[a["seq"]]["gen"] != a["gen"]
                     or by_seq[a["seq"]]["account"] != a["account"] or by_seq[a["seq"]]["kind"] != "order_accepted"
                     or by_seq[a["seq"]]["body"]["client_id"] != a["client_id"] or a["order"] != a["seq"]]
        problems, differ = [], []
        for user in state["users"]:
            balance = ctx["served"][user["account"]]["balance"]
            mark = balance.get("watermark", {}) if isinstance(balance, dict) else {}
            at = balances_at(items, int(mark.get("seq", 0)))
            for asset in ("BTC", "USDT"):
                want = at.get((user["account"], asset))
                if want is None or str(balance.get(f"{asset.lower()}_available")) != want["available"] or str(balance.get(f"{asset.lower()}_reserved")) != want["reserved"]:
                    differ.append({"user": user["label"], "asset": asset, "served": balance, "archive": want})
        at_head = balances_at(items, int(h_archive.split(":")[1]))
        for account, owner in state.get("r8_owners", {}).items():
            for entry in owner["balances"]:
                asset, values = entry.split("=", 1)
                available, reserved = values.split("/")
                want = at_head.get((account, asset))
                if want is None or (want["available"], want["reserved"]) != (available, reserved):
                    differ.append({"account": account, "asset": asset, "r8": values, "archive": want})
        late_account = state["late"]["user"]["account"]
        late_order = state["late"]["user"]["order"]
        late_seq = late_order.get("watermark", {}).get("seq") if isinstance(late_order, dict) else None
        late_in_journal = late_seq is not None and by_seq.get(late_seq, {}).get("account") == late_account and late_seq > ctx["cut"]
        opened = [s_ for s_, r in by_seq.items() if r["kind"] == "account_opened" and r["account"] == late_account]
        (RIG / "evidence" / "balance-differences.json").write_text(json.dumps(differ, sort_keys=True))
        if copied != h_archive:
            problems.append("the copied archive's hash at the recovery cut disagrees with R2")
        if fails:
            problems.append(f"replay failures {names}")
        if missing or unmatched:
            problems.append(f"acknowledged orders missing {len(missing)} or different {len(unmatched)}")
        if differ:
            problems.append(f"{len(differ)} balance differences")
        if not late_in_journal or not opened or min(opened) <= ctx["cut"]:
            problems.append("the late user's account and order are not in the journal after the database cut")
        verify_p(problems)
        return {"archive_records": len(cut), "acked": len(acked), "missing": len(missing), "different": len(unmatched), "oracle_fails": fails,
                "excluded_checks": sorted(NOT_FOR_LIVE_JOURNALS), "balance_differences": len(differ),
                "late_account_opened_at": opened, "database_cut": ctx["cut"], "late_order_seq": late_seq}

    def r10():
        r = run([str(DEPLOY / "database-backup.sh"), "full"], env={**env, "FBX_POSTGRES_CONTAINER": f"{RESTORED}-postgres-1"}, check=False, timeout=3600)
        verify_r10(r.returncode, r.stdout + r.stderr, 0)
        s_ = run([str(DEPLOY / "recovery" / "seal-secrets.sh"), str(RIG / "restored" / "secrets"), str(RIG / "owner" / "recipients"),
                  BACKUP_BUCKET], env=seal_env(env, state, "restored"), check=False)
        verify_r10(r.returncode, r.stdout + r.stderr, s_.returncode)
        return {"backup": (r.stdout + r.stderr)[-200:], "seal": s_.stdout.strip()}

    try:
        restore_steps([("R9.serve", r9), ("R9a.first_new_order", r9a), ("R9b.first_order_archived", r9b),
                       ("P.archive_proofs", proofs), ("R10.backups_again", r10)])
    except SystemExit:
        stopped = compose(RESTORED, env, "stop", "front", "exchange", check=False, timeout=600)
        say(f"stop front and exchange after recovery check failure: exit {stopped.returncode}")
        raise


def verify_rail_release(restored_head, full_walk_end):
    generation, seq, _ = restored_head.split(":")
    walked = full_walk_end.split(":") if full_walk_end else ()
    stop_unless(len(walked) == 3 and walked[0] == generation and walked[1].isdigit()
                and (full_walk_end == restored_head or int(walked[1]) > int(seq)),
                "R13: both rails stay paused until R12 independently verifies the recovered head")


def verify_early_rail_stop(restored_head):
    try:
        verify_rail_release(restored_head, None)
    except StopLine as blocked:
        return {"pause": str(blocked), "enforcement": "harness stop line"}
    raise StopLine("R13: the harness permitted early rail release")


def run_full_walk(env):
    name = f"{RESTORED}-r12"
    try:
        walk = compose(RESTORED, env, "run", "--name", name, "--rm", "--no-deps", "-T", "exchange",
                       "check-records", check=False, timeout=3600)
    except RuntimeError:
        removed = run(["docker", "rm", "-f", name], check=False, timeout=10)
        say(f"remove the independent walk container: exit {removed.returncode}")
        raise
    (RIG / "evidence" / "R12-check-records.txt").write_text(walk.stdout + walk.stderr)
    return walk


def wait_for_background(env, log_name="restored-archive-walk.log"):
    deadline = now() + 3 * 3600
    while now() < deadline:
        logs = timestamped_logs(RESTORED, env, "exchange")
        found = re.findall(r"^.*archive walk: \d+ checked.*$", logs, re.M)
        if found or re.search(r"breach", logs):
            break
        time.sleep(10 if CORRUPT_PREFIX else 30)
    (RIG / "evidence" / log_name).write_text(logs)
    return found[-1] if found else None


def phase_audit():
    state = load()
    env = restored_env()
    kept = state["h_archive"]

    def background_walk():
        line = wait_for_background(env)
        mark = postgres(RESTORED, env, "journal", "SELECT through FROM archive_walk WHERE breach IS NULL")
        duration = re.search(r"done in (\d+) ms", line or "")
        stop_unless(duration and mark.returncode == 0 and mark.stdout.strip().isdigit()
                    and int(mark.stdout.strip()) >= int(kept.split(":")[1]),
                    f"the background walk did not cleanly reach the restored head: {line}")
        return {"line": line, "walk_ms": int(duration.group(1)), "verified_through": int(mark.stdout.strip())}

    def full_walk():
        walk = run_full_walk(env)
        walked = verify_full_walk(walk.returncode, walk.stdout)
        verify_rail_release(kept, walked)
        state["full_walk_end"] = walked
        save(state)
        return {"full_walk_end": walked, "restored_head": kept}

    def rail_release():
        verify_rail_release(kept, state.get("full_walk_end"))
        return {"enforcement": "harness stop line", "rail_release_allowed": True}

    restore_steps([("R13.early_resume_refused", lambda: verify_early_rail_stop(kept)),
                   ("after.background_walk", background_walk), ("R12.full_walk", full_walk),
                   ("R13.rail_release_gate", rail_release)])


def plant_archive_prefix(env, state):
    generation = state["h_archive"].split(":")[0]
    earliest = postgres(RESTORED, env, "journal", "SELECT min(first) FROM segment")
    stop_unless(earliest.returncode == 0 and earliest.stdout.strip().isdigit(), "the restored journal has no prefix")
    first = int(earliest.stdout.strip())
    stop_unless(first < state["growth_checkpoint"], "the corruption must be before the archive checkpoint")
    key = f"{generation}/{first:020d}"
    path = f"r/fbx-journal/{key}"
    original = records_mc(env, "cat", path).stdout
    _, rest = original.split("\n", 1)
    planted = '{"corrupt":true}\n' + rest
    records_mc(env, "pipe", path, stdin=planted)
    stop_unless(records_mc(env, "cat", path).stdout == planted, "the archive prefix was not corrupted")
    state["corrupt_segment"] = key
    save(state)
    return {"segment": key, "first_record": first, "checkpoint": state["growth_checkpoint"]}


def prove_corrupt_prefix_stops_rails(env, state):
    kept = state["h_archive"]

    def background_refuses():
        compose(RESTORED, env, "up", "-d", "exchange", timeout=2400)
        wait_for_background(env)
        breach = postgres(RESTORED, env, "journal",
                          "SELECT lpad(breach_first::text, 20, '0') FROM archive_walk WHERE breach IS NOT NULL")
        stop_unless(breach.returncode == 0 and breach.stdout.strip() == state["corrupt_segment"].split("/")[1], "the background audit did not latch the planted prefix breach")
        return {"segment": state["corrupt_segment"]}

    def independent_refuses():
        walk = run_full_walk(env)
        stop_unless(walk.returncode != 0 and state["corrupt_segment"] in walk.stdout + walk.stderr,
                    "R12 did not refuse the planted prefix")
        return {"check_records_rc": walk.returncode, "segment": state["corrupt_segment"]}

    def restart_refuses():
        compose(RESTORED, env, "up", "-d", "--force-recreate", "--no-deps", "exchange", timeout=2400)
        wait_for_background(env, "restored-restart-breach.log")
        logs = (RIG / "evidence" / "restored-restart-breach.log").read_text()
        stop_unless("every start refuses" in logs and state["corrupt_segment"] in logs,
                    "the restarted writer did not refuse on the latched breach")
        return {"segment": state["corrupt_segment"], "every_start_refuses": True}

    restore_steps([("after.background_breach", background_refuses),
                   ("R12.planted_prefix_refused", independent_refuses),
                   ("R13.restart_refused", restart_refuses),
                   ("R13.rail_release_refused", lambda: verify_early_rail_stop(kept))])


def timestamped_logs(project, env, service):
    return compose(project, env, "logs", "--no-color", "--timestamps", service, check=False).stdout


def phase_fence():
    state = load()
    t = start()
    fence_env = {"old credentials": stack_env(RIG / "old-host" / "secrets", RIG / "primary" / "invites", "primary"),
                 "valid credentials": {**stack_env(RIG / "old-host" / "secrets", RIG / "primary" / "invites", "restored"),
                                       "FBX_RIG_HOST_BACKUP": str(RIG / "hosts" / "primary" / "backup.env")}}
    generations = lambda: sorted(w.rstrip("/") for w in records_mc(fence_env["old credentials"], "ls", "r/fbx-journal").stdout.split()
                                 if re.fullmatch(r"[0-9a-f]{32}/", w))
    before = generations()
    generation, head, _ = state["h_archive"].split(":")
    head_seq = int(head)
    results, logs = {}, []
    backup_refusal = None
    u0_key = state["users"][0]["keys"][0]
    for mode, data, creds, refusal in (("A", "old data", "old credentials", r"(?i)access denied|accessdenied|invalidaccesskeyid|does not exist in our records|signaturedoesnotmatch|forbidden|account is disabled"),
                                       ("B", "old data", "valid credentials", r"behind the archive"),
                                       ("C", "empty volumes", "valid credentials", r"has archived nothing")):
        env = fence_env[creds]
        compose(PRIMARY, env, "down", "-v", "--remove-orphans", timeout=600, check=False)
        if data == "old data":
            compose(PRIMARY, env, "create", "postgres", timeout=600)
            run(["docker", "run", "--rm", "-v", f"{OLD_DISK}:/from:ro", "-v", f"{PRIMARY}_postgres:/to", "alpine", "sh", "-c",
                 "rm -rf /to/* && cp -a /from/. /to/"])
        started = now()
        compose(PRIMARY, env, "up", "-d", "--wait", "front", "mailpit", timeout=600, check=False)
        deadline = now() + 180
        text = ""
        while now() < deadline:
            text = timestamped_logs(PRIMARY, env, "exchange")
            if re.search(refusal, text):
                break
            time.sleep(5)
        try:
            base = f"http://127.0.0.1:{published(PRIMARY, env, 'exchange', 8081)}"
            order_body = json.dumps({"client_id": 888_000_000 + ord(mode), "side": "buy", "price": state["resting_base"] - 9000, "lots": 1, "tif": "gtc"}).encode()
            order_status, order_answer = fbx_request.signed(base, u0_key, "POST", "/v1/orders", order_body, generation=generation)
        except Exception as e:
            order_status, order_answer = 0, f"not listening: {e}"
        time.sleep(10)
        if mode == "A":
            wal = postgres(PRIMARY, env, "postgres", "SELECT pg_create_restore_point('fenced'); SELECT pg_walfile_name(pg_switch_wal())")
            stop_unless(wal.returncode == 0 and re.fullmatch(r"[0-9A-F]{24}", wal.stdout.strip().splitlines()[-1]),
                        "the fenced PostgreSQL instance could not create a test WAL segment")
            wal_name = wal.stdout.strip().splitlines()[-1]
            push = compose(PRIMARY, env, "exec", "-T", "-u", "postgres", "-w", "/var/lib/postgresql/data", "postgres",
                           "pgbackrest", "archive-push", f"pg_wal/{wal_name}", check=False, timeout=120)
            logs.append(f"===== old database WAL push {wal_name}, exit {push.returncode} =====\n{push.stdout}{push.stderr}")
            backup_refusal = {"wal": wal_name, "rc": push.returncode, "denied": bool(re.search(r"403|AccessDenied|InvalidAccessKeyId", push.stdout + push.stderr))}
        old_rows = []
        if data == "old data":
            q = compose(PRIMARY, env, "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-d", "journal", "-c",
                        f"SELECT seq, line FROM journal WHERE seq > {head_seq} ORDER BY seq", check=False)
            old_rows = [l.split("|", 1) for l in q.stdout.splitlines() if "|" in l]
        text = timestamped_logs(PRIMARY, env, "exchange")
        lines = [l for l in text.splitlines() if re.search(refusal, l)]
        logs.append(f"===== mode {mode}: {data}, {creds}, started {utc(started)} =====\n{text}")
        results[mode] = {"data": data, "credentials": creds, "refusal_lines": len(lines), "first_refusal": lines[0][:300] if lines else None,
                         "order_status": order_status, "order_answer": str(order_answer)[:200], "old_rows_past_the_archive_head": len(old_rows),
                         "started": utc(started)}
        results[mode]["old_rows"] = old_rows
        compose(PRIMARY, env, "down", "-v", "--remove-orphans", timeout=600, check=False)
    after = generations()
    pushed = aws_cli(fence_env["old credentials"], "s3api", "list-objects-v2", "--bucket", BACKUP_BUCKET, "--prefix", "pgbackrest/archive/",
                     "--query", "Contents[].{key:Key,modified:LastModified}", "--output", "json", check=False)
    objects = json.loads(pushed.stdout or "[]") or []
    (RIG / "evidence" / "backup-wal-objects.json").write_text(json.dumps(objects))
    old_timeline_pushes = [obj["key"] for obj in objects if re.search(r"/00000001[0-9A-F]{16}-", obj["key"])
                           and datetime.fromisoformat(obj["modified"].replace("Z", "+00:00")).timestamp() > state["fence_at"]]
    items = archive_lines(fence_env["valid credentials"])
    bucket = {json.loads(l)["seq"]: l for l in items}
    archived_old = [(m, seq) for m, r in results.items() for seq, line in r.pop("old_rows") if bucket.get(int(seq)) == line]
    r9a = datetime_of(state["first_new"]["at"])
    (RIG / "evidence" / "fence-old-stack.log").write_text("\n".join(logs))
    refused = all(r["refusal_lines"] > 0 and r["order_status"] != 200 for r in results.values())
    stamp = lambda line: (re.search(r"\d{4}-\d\d-\d\dT[\d:.]+Z", line or "") or re.search("$", "")).group(0)
    after_restore = all(r["first_refusal"] and stamp(r["first_refusal"]) > r9a for r in results.values())
    ok = (before == after and refused and not archived_old and after_restore and not old_timeline_pushes
          and pushed.returncode == 0 and backup_refusal and backup_refusal["rc"] != 0 and backup_refusal["denied"])
    record("fence.old_stack_restarted", t, 0 if ok else 1, generations_before=before, generations_after=after,
           old_rows_found_in_the_bucket=archived_old, old_timeline_wal_pushed_after_the_fence=old_timeline_pushes,
           old_backup_push=backup_refusal, first_new_order_at=r9a, refusals_after_the_restore=after_restore, modes=results,
           unproven_until_aws="IAM TokenIssueTime and ec2:SourceInstanceARN evaluation, instance-role credential lifetime (up to 6 h), S3 Object Lock and create-only puts on AWS; the rig fences each host's own records and backup users")
    if not ok:
        raise SystemExit("the fence did not hold")


def datetime_of(t):
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(t)) + f".{int(t % 1 * 1e9):09d}Z"


def phase_measure():
    state = load()
    steps = [json.loads(l) for l in STEPS.read_text().splitlines()]
    by = {s["step"]: s for s in steps}
    rto = state["first_new"]["at"] - state["disaster_at"] if state.get("first_new") else None
    archive_bytes = sum(p.stat().st_size for p in (RIG / "evidence" / "archive").rglob("*") if p.is_file()) if (RIG / "evidence" / "archive").exists() else None
    last = state.get("last_acked")
    record("measure", start(), 0, rto_seconds=rto and round(rto, 1), acked_before_disaster=state.get("acked_count"),
           last_acked=last and f"{last['gen']}:{last['seq']}", restored_head=state.get("restored_head"), h_archive=state.get("h_archive"),
           step_seconds={k_: v["seconds"] for k_, v in by.items() if k_.startswith("R")}, archive_bytes=archive_bytes,
           grown_to=state.get("grown_to"),
           critical_path_seconds={k_: by[k_]["seconds"] for k_ in ("R4.restore_database", "R6.catch_up", "R7.verify_checkpoint") if k_ in by})


def phase_evidence():
    state = load()
    keep = {k_: v for k_, v in state.items() if k_ not in ("users", "revoked", "late", "pre_disaster_session", "growth_keys")}
    late = state.get("late", {})
    keep["late"] = {**{k_: v for k_, v in late.items() if k_ not in ("user", "password_change", "new_key", "revoked_key")},
                    "user_account": late.get("user", {}).get("account"), "user_order": late.get("user", {}).get("order")}
    keep["users"] = [{"label": u["label"], "account": u["account"], "identity": u["identity"], "keys": len(u["keys"]),
                      "resting": u["resting"]} for u in state.get("users", [])]
    (RIG / "evidence" / "state-redacted.json").write_text(json.dumps(keep, indent=1, sort_keys=True))
    shutil.copy(STEPS, RIG / "evidence" / "steps.jsonl")
    run(["tar", "-C", str(RIG), "-czf", str(RIG / "evidence.tgz"), "evidence"])
    say(f"evidence {RIG / 'evidence.tgz'} {(RIG / 'evidence.tgz').stat().st_size} bytes")


def phase_clean():
    env = stack_env(RIG / "old-host" / "secrets", RIG / "primary" / "invites")
    for project in (PRIMARY, RESTORED):
        subprocess.run(["docker", "compose", "-p", project, *files(), "down", "-v", "--remove-orphans"], env=env, capture_output=True, timeout=600)
    subprocess.run(["docker", "compose", "-p", S3, "-f", str(DEPLOY / "compose.yaml"), "-f", str(HERE / "s3.compose.yaml"), "down", "-v"],
                   env=env, capture_output=True, timeout=600)
    subprocess.run(["docker", "network", "rm", NETWORK, BACKUP_NETWORK], capture_output=True)
    subprocess.run(["docker", "volume", "rm", OLD_DISK], capture_output=True)


def main():
    phase = sys.argv[1] if len(sys.argv) > 1 else ""
    phases = {"up": phase_up, "seed": phase_seed, "grow": phase_grow, "checkpoint": phase_checkpoint, "traffic": phase_traffic_and_disaster, "restore": phase_restore,
              "fence": phase_fence, "audit": phase_audit, "measure": phase_measure, "evidence": phase_evidence, "clean": phase_clean}
    if phase not in phases:
        sys.exit(f"usage: rehearsal.py {'|'.join(phases)}")
    phases[phase]()


if __name__ == "__main__":
    main()
