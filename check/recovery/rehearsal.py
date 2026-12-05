import http.client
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
NETWORK = os.environ.get("FBX_RIG_NETWORK", "g14-rig-s3")
PRIMARY, RESTORED, S3 = "g14p", "g14r", "g14s3"
USERS = int(os.environ.get("FBX_RIG_USERS", "6"))
TRAFFIC_S = int(os.environ.get("FBX_RIG_TRAFFIC_S", "1800"))
GROW_TO = int(os.environ.get("FBX_RIG_GROW_TO", "0"))
BACKUP_BUCKET = "fbx-database-backup"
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
    r = subprocess.run(args, env=env, capture_output=True, text=True, timeout=timeout, input=stdin)
    if check and r.returncode != 0:
        raise RuntimeError(f"{' '.join(map(str, args))[:300]} exited {r.returncode}: {r.stderr[-3000:]} {r.stdout[-2000:]}")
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
        "FBX_TAG": "g14", "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc"),
        "FBX_RIG_NETWORK": NETWORK, "FBX_RIG_DIR": str(RIG),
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
                "-e", "MC_CONFIG_DIR=/tmp/mc", "--entrypoint", "sh", "fbx-minio:g14", "-c", script], env=env)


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


def published(project, env, service, inner):
    out = compose(project, env, "port", service, str(inner)).stdout.strip()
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


def seal_env(env, state, host="primary"):
    values = dict(l.split("=", 1) for l in (RIG / "hosts" / host / "backup.env").read_text().splitlines() if "=" in l)
    return {**env, "AWS_ACCESS_KEY_ID": values["PGBACKREST_REPO1_S3_KEY"], "AWS_SECRET_ACCESS_KEY": values["PGBACKREST_REPO1_S3_KEY_SECRET"], "AWS_REGION": "us-west-2",
            "FBX_S3_ENDPOINT": f"https://127.0.0.1:{state['dbbackup_port']}", "FBX_S3_CA": str(RIG / "s3" / "certs" / "public.crt"),
            "AWS_CA_BUNDLE": str(RIG / "s3" / "certs" / "public.crt"), "FBX_POSTGRES_IMAGE": "fbx-postgres:g14"}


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
    run(["docker", "run", "--rm", "-v", f"{RIG / 'owner'}:/o", "--entrypoint", "sh", "fbx-postgres:g14", "-c",
         f"age-keygen -o /o/identity 2>/dev/null && age-keygen -y /o/identity > /o/recipients && chown {os.getuid()}:{os.getgid()} /o/identity /o/recipients"])
    record("rig.images", t, 0, postgres=run(["docker", "run", "--rm", "--entrypoint", "sh", "fbx-postgres:g14", "-c",
                                              "pgbackrest version; age --version"]).stdout.strip())
    t = start()
    run(["docker", "network", "create", NETWORK], check=False)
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
    def __init__(self, base, users, fast=False):
        self.base, self.users, self.fast = base, users, fast
        self.local = threading.local()
        self.context = ssl.create_default_context()
        self.lock = threading.Lock()
        self.acked = []
        self.failures = 0
        self.attempts = 0
        self.statuses = {}
        self.last_error = None
        self.waited = 0.0
        self.stop = threading.Event()
        self.last_ok = None

    def worker(self, user, key, seed):
        rnd = random.Random(seed)
        cid = seed * 10_000_000
        while not self.stop.is_set():
            cid += 1
            price = self.price + rnd.randint(-200, 200)
            side = rnd.choice(("buy", "sell"))
            tif = rnd.choice(("ioc", "ioc", "ioc", "gtc"))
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
                elif status not in (409, 429):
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


def phase_grow():
    state = load()
    if not GROW_TO:
        say("no growth asked (FBX_RIG_GROW_TO unset)")
        return
    env = stack_env(RIG / "primary" / "secrets", RIG / "primary" / "invites")
    stack = stack_handle(PRIMARY, env, RIG / "primary" / "invites" / "invites")
    per_user = int(os.environ.get("FBX_RIG_GROW_KEYS_PER_USER", "16"))
    growers = []
    for user in state["users"]:
        c, status, who = signed_in(stack, user)
        if status != 200 or who.get("authenticator_assurance_level") != "aal2":
            raise RuntimeError(f"{user['label']} could not reach aal2 to make growth keys: {status}")
        keys = []
        for _ in range(per_user):
            deadline = now() + 900
            while True:
                status, key = pil.v1(stack, c, "POST", "/v1/keys", {"scope": "trade", "ranges": []})
                if not (status == 429 and key.get("code") == "rate" and now() < deadline):
                    break
                time.sleep(5)
            if status != 200:
                raise RuntimeError(f"{user['label']}'s growth key answered {status}: {key}")
            path = RIG / "keys" / f"grow-{user['label']}-{key['id'][:8]}.json"
            path.write_text(json.dumps({"account": user["account"], "id": key["id"], "scope": "trade", "secret": key["secret"]}))
            os.chmod(path, 0o600)
            keys.append(str(path))
        growers.append({**user, "keys": keys})
    save(state)
    driver = Driver(stack.base, growers, fast=True)
    t = start()
    first = journal_head()
    driver.start(per_key=1)
    last_report = now()
    while journal_head() < GROW_TO:
        time.sleep(15)
        if now() - last_report > 120:
            say(f"grow: journal head {journal_head()}, acked {len(driver.acked)}, answers {driver.statuses}, "
                f"mean wait {round(driver.waited / max(driver.attempts, 1), 3)} s, last error {driver.last_error}")
            last_report = now()
    driver.stop.set()
    for th in driver.threads:
        th.join(timeout=60)
    head = journal_head()
    with (RIG / "evidence" / "acked-grow.json").open("w") as f:
        json.dump(driver.acked, f)
    state["grown_to"] = head
    save(state)
    record("grow", t, 0, journal_from=first, journal_to=head, records_per_second=round((head - first) / (now() - t), 1),
           acked=len(driver.acked), failures=driver.failures)


def phase_traffic_and_disaster():
    state = load()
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
    grown = RIG / "evidence" / "acked-grow.json"
    if grown.exists():
        acked_before = json.loads(grown.read_text()) + acked_before
    run(["docker", "volume", "create", "g14-old-host-postgres"])
    run(["docker", "run", "--rm", "-v", f"{PRIMARY}_postgres:/from:ro", "-v", "g14-old-host-postgres:/to", "alpine", "sh", "-c", "cp -a /from/. /to/"])
    compose(PRIMARY, env, "down", "-v", "--remove-orphans", timeout=600)
    shutil.rmtree(RIG / "primary" / "secrets")
    left = run(["docker", "volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={PRIMARY}"]).stdout.split()
    (RIG / "evidence" / "acked.json").write_text(json.dumps(acked_before))
    last = max(acked_before, key=lambda a: a["seq"]) if acked_before else None
    state.update({"disaster_at": disaster_at, "killed_at": killed_at, "last_acked": last, "acked_count": len(acked_before)})
    save(state)
    record("disaster", td, 0, disaster_at=utc(disaster_at), killed_at=utc(killed_at), volumes_left=left,
           secrets_left=(RIG / "primary" / "secrets").exists(), acked=len(acked_before), last_acked_seq=last and last["seq"],
           old_host_disk_kept_for_the_fence_variant="g14-old-host-postgres")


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
    state["pre_disaster_session"] = {"user": "u2", "cookies": {ck.name: ck.value for ck in sessions["u2"].jar}}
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
    record("late.changes", t, 0 if ok else 1, **{k_: v for k_, v in late.items() if k_ != "user"},
           late_user_account=late_account, late_order_status=late["user"]["order_status"])
    if not ok:
        raise RuntimeError("the late changes did not all happen inside the loss window")


def records_mc(env, *args, check=True):
    secret = [l.split("=", 1)[1] for l in (RIG / "s3" / "secrets" / "minio.env").read_text().splitlines() if l.startswith("MINIO_ROOT_PASSWORD=")][0]
    return run(["docker", "run", "--rm", "--network", NETWORK, "-e", f"MC_HOST_r=http://fbx:{secret}@minio:9000", "--entrypoint", "mc",
                "fbx-minio:g14", *args], env=env, check=check)


def archive_lines(env):
    out = RIG / "evidence" / "archive"
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    run(["docker", "run", "--rm", "--network", NETWORK, "-u", f"{os.getuid()}:{os.getgid()}", "-v", f"{out}:/out", "-e",
         "MC_CONFIG_DIR=/tmp/mc", "-e", "MC_HOST_r=http://fbx:" + [l.split("=", 1)[1] for l in (RIG / "s3" / "secrets" / "minio.env").read_text().splitlines()
                                                                 if l.startswith("MINIO_ROOT_PASSWORD=")][0] + "@minio:9000",
         "--entrypoint", "mc", "fbx-minio:g14", "mirror", "--quiet", "r/fbx-journal", "/out"], env=env, timeout=3600)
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


def verify_r1(user_info):
    stop_unless("disabled" in user_info, f"R1: the old host's records user is not disabled: {user_info[-200:]}")


def verify_r2(rc, stdout):
    end = re.search(r"^end: (\S+) (\S+)$", stdout, re.M)
    stop_unless(rc == 0 and end and re.search(r"^stop: end$", stdout, re.M) and re.search(r", 0 not on the chain$", stdout, re.M)
                and not re.search(r"^not on the chain: ", stdout, re.M),
                f"R2: the archive walk did not end cleanly (exit {rc}): {stdout[-300:]}")
    return f"{end.group(1)}:{end.group(2)}"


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
    stop_unless(rc in (0, 4) and head == h_archive, f"R7: catch-up exit {rc}, head {head} is not the archive's {h_archive}")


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
        except StopLine as e:
            record(name, t, 1, stop_line=str(e))
            raise SystemExit(f"STOP at {name}: {e}")
        record(name, t, 0, **extra)


def phase_restore():
    state = load()
    env = restored_env()
    ctx = {}

    def r1():
        records_mc(env, "admin", "user", "disable", "r", HOST_USERS["primary"])
        dbbackup_mc(env, f"mc --insecure admin user disable b {BACKUP_USERS['primary']} >/dev/null")
        info = records_mc(env, "admin", "user", "info", "r", HOST_USERS["primary"]).stdout
        info += dbbackup_mc(env, f"mc --insecure admin user info b {BACKUP_USERS['primary']}").stdout
        state["fence_at"] = now()
        save(state)
        verify_r1(info.lower())
        stop_unless(info.lower().count("disabled") >= 2, "R1: the old host's database backup user is not disabled")
        return {"how": "the old host's records and database backup users disabled (rig stand-in for revoking the writer role's sessions issued before the fence)"}

    def r3():
        host_user(env, "restored")
        backup_user(env, "restored")
        volumes = run(["docker", "volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={RESTORED}"]).stdout.split()
        verify_r3(volumes, env["FBX_INVITES_DIR"])
        return {"volumes": volumes, "invites": env["FBX_INVITES_DIR"], "host_user": HOST_USERS["restored"]}

    def r2():
        secret = (RIG / "hosts" / "restored" / "s3.env").read_text().split("=", 1)[1].strip()
        walk = run(["docker", "run", "--rm", "--network", NETWORK, "-e", "FBX_BUCKET=fbx-journal", "-e", "AWS_ENDPOINT_URL=http://minio:9000",
                    "-e", "FBX_S3_PATH_STYLE=1", "-e", f"AWS_ACCESS_KEY_ID={HOST_USERS['restored']}", "-e", f"AWS_SECRET_ACCESS_KEY={secret}",
                    "-e", "AWS_REGION=us-east-1", "fbx-exchange:g14", "check-records"], env=env, check=False, timeout=3600)
        (RIG / "evidence" / "R2-check-records.txt").write_text(walk.stdout + walk.stderr)
        ctx["h_archive"] = state["h_archive"] = verify_r2(walk.returncode, walk.stdout)
        save(state)
        return {"h_archive": ctx["h_archive"], "walk": walk.stdout.strip()[-300:]}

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
        ended = compose(RESTORED, env, "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-d", "kratos", "-c",
                        "TRUNCATE sessions CASCADE; SELECT count(*) FROM sessions", check=False)
        said = json.loads(suspend.stdout.strip().splitlines()[-1]) if suspend.returncode == 0 and suspend.stdout.strip() else {}
        stop_unless(suspend.returncode == 0 and said.get("suspended", 0) > 0, f"R7b: suspend-keys failed: {suspend.stdout[-200:]} {suspend.stderr[-300:]}")
        stop_unless(ended.returncode == 0 and ended.stdout.strip().splitlines()[-1] == "0", f"R7b: sessions not ended: {ended.stdout} {ended.stderr[-200:]}")
        return {"suspend": said, "sessions_left": ended.stdout.strip().splitlines()[-1]}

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

    def r9a():
        compose(RESTORED, env, "up", "-d", "--wait", "front", "mailpit", timeout=2400)
        stack = ctx["stack"] = stack_handle(RESTORED, env, RIG / "operator" / "invites" / "invites")
        served = ctx["served"] = {}
        for user in state["users"]:
            status, open_orders = fbx_request.signed(stack.base, user["keys"][0], "GET", "/v1/orders/open")
            status_b, balance = fbx_request.signed(stack.base, user["keys"][0], "GET", "/v1/balance")
            served[user["account"]] = {"open": open_orders, "balance": balance}
            (RIG / "evidence" / f"served-{user['label']}.json").write_text(json.dumps({"balance": balance, "open": open_orders}, sort_keys=True))
        body = json.dumps({"client_id": 777_000_001, "side": "buy", "price": state["resting_base"] - 5000, "lots": 1, "tif": "gtc"}).encode()
        status, answer = fbx_request.signed(stack.base, state["users"][0]["keys"][0], "POST", "/v1/orders", body)
        state["first_new"] = {"status": status, **(answer if isinstance(answer, dict) else {"raw": str(answer)}), "at": now()}
        save(state)
        verify_r9a(status, answer)
        return {"answer": state["first_new"]}

    def r9():
        stack = ctx["stack"]
        raw = {}
        late = state["late"]
        users = {u["label"]: u for u in state["users"]}
        cookies = state["pre_disaster_session"]["cookies"]
        old_session = pil.k.Client(stack.auth)
        for name, value in cookies.items():
            old_session.jar.set_cookie(__import__("http.cookiejar").cookiejar.Cookie(0, name, value, None, False, "127.0.0.1", False, False, "/", True, False, None, False, None, None, {}))
        raw["a session from before the disaster"] = old_session.call("GET", "/sessions/whoami")[0]
        for user in state["users"]:
            for key in user["keys"]:
                raw[f"key {Path(key).stem} before its owner confirms"] = fbx_request.signed(stack.base, key, "GET", "/v1/balance")[0]
        for user in state["users"]:
            c, status, who = signed_in(stack, user)
            raw[f"sign_in {user['label']}"] = who.get("authenticator_assurance_level") if status == 200 else status
            for key in user["keys"]:
                if key == late["revoked_key"]["path"]:
                    continue
                key_id = json.loads(Path(key).read_text())["id"]
                raw[f"key {Path(key).stem} confirmed by its owner"] = pil.v1(stack, c, "POST", f"/v1/keys/{key_id}/confirm")[0]
                raw[f"key {Path(key).stem} after"] = fbx_request.signed(stack.base, key, "GET", "/v1/balance")[0]
            ids = {o.get("id") for o in (ctx["served"][user["account"]]["open"].get("orders") or [])}
            raw[f"resting {user['label']}"] = sum(1 for r in user["resting"] if r["order"] in ids)
        for key in state["revoked"]:
            raw[f"revoked before the window {Path(key).stem}"] = fbx_request.signed(stack.base, key, "GET", "/v1/balance")[0]
        raw["late user signs in"] = pil.password_login(stack, late["user"]["address"], late["user"]["password"])[1]
        raw["late new key (u2)"] = fbx_request.signed(stack.base, late["new_key"]["path"], "GET", "/v1/balance")[0]
        raw["late revoked key (u3), not confirmed"] = fbx_request.signed(stack.base, late["revoked_key"]["path"], "GET", "/v1/balance")[0]
        c, status, who = signed_in(stack, users["u4"])
        raw["u4 old password"] = who.get("authenticator_assurance_level") if status == 200 else status
        raw["u4 new password"] = pil.password_login(stack, users["u4"]["address"], late["password_change"]["new_password"])[1]
        (RIG / "evidence" / "r9-raw.json").write_text(json.dumps(raw, indent=1, sort_keys=True))
        kept = [k_ for u in state["users"] for k_ in u["keys"] if k_ != late["revoked_key"]["path"]]
        expected = {"a session from before the disaster": 401}
        expected.update({f"key {Path(k_).stem} before its owner confirms": 401 for u in state["users"] for k_ in u["keys"]})
        expected.update({f"sign_in {u['label']}": "aal2" for u in state["users"]})
        expected.update({f"key {Path(k_).stem} confirmed by its owner": (200, 204) for k_ in kept})
        expected.update({f"key {Path(k_).stem} after": 200 for k_ in kept})
        expected.update({f"resting {u['label']}": len(u["resting"]) for u in state["users"]})
        expected.update({f"revoked before the window {Path(k_).stem}": 401 for k_ in state["revoked"]})
        expected.update({"late user signs in": 400, "late new key (u2)": 401, "late revoked key (u3), not confirmed": 401,
                         "u4 old password": "aal2", "u4 new password": 400})
        verify_r9(raw, expected)
        return {"answers": len(raw)}

    def r9b():
        mark = state["first_new"].get("watermark") or {}
        archived, holder = False, None
        deadline = now() + 60
        while now() < deadline and not archived and mark:
            listing = records_mc(env, "ls", f"r/fbx-journal/{mark['gen']}/").stdout.split()
            firsts = sorted(int(w.rstrip("/")) for w in listing if re.fullmatch(r"\d{20}", w.rstrip("/")))
            candidates = [f for f in firsts if f <= mark["seq"]]
            if candidates:
                holder = f"{mark['gen']}/{candidates[-1]:020d}"
                text = records_mc(env, "cat", f"r/fbx-journal/{holder}").stdout
                archived = any(json.loads(l).get("seq") == mark["seq"] for l in text.rstrip("\n").split("\n")[:-1])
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
                     or by_seq[a["seq"]]["account"] != a["account"] or by_seq[a["seq"]]["kind"] != "order_accepted" or a["order"] != a["seq"]]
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
            problems.append("the copied archive's end is not R2's")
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
        s_ = run([str(DEPLOY / "recovery" / "seal-secrets.sh"), str(RIG / "restored" / "secrets"), str(RIG / "owner" / "recipients"),
                  BACKUP_BUCKET], env=seal_env(env, state, "restored"), check=False)
        stop_unless(r.returncode == 0 and "completed successfully" in r.stdout + r.stderr and s_.returncode == 0,
                    f"R10: backup {r.returncode} or seal {s_.returncode} failed")
        return {"backup": (r.stdout + r.stderr)[-200:], "seal": s_.stdout.strip()}

    def background_walk():
        deadline = now() + 3 * 3600
        line = None
        while now() < deadline:
            logs = compose(RESTORED, env, "logs", "--no-color", "--timestamps", "exchange", check=False).stdout
            found = re.findall(r"^.*archive walk: \d+ checked.*$", logs, re.M)
            breach = re.findall(r"^.*breach.*$", logs, re.M)
            if found or breach:
                line = (found or breach)[-1]
                break
            time.sleep(30)
        stop_unless(line and not re.search(r"breach", line), f"the background walk after serving did not finish cleanly: {line}")
        return {"line": line}

    def full_walk():
        kept = ctx["h_archive"]
        r2()
        walked = ctx["h_archive"]
        ctx["h_archive"] = state["h_archive"] = kept
        save(state)
        stop_unless(int(walked.split(":")[1]) >= int(kept.split(":")[1]), f"the full walk ends at {walked}, before the restored head {kept}")
        return {"full_walk_end": walked, "restored_head": kept}

    restore_steps([("R1.fence", r1), ("R3.new_stack", r3), ("R4.unseal", r4), ("R5.restore_database", r5),
                   ("R6.postgres", r6), ("R7.catch_up", r7), ("R7b.keys_and_sessions", r7b), ("R8.prove", r8), ("R9a.first_new_order", r9a),
                   ("R9.serve", r9), ("R9b.first_order_archived", r9b), ("P.archive_proofs", proofs), ("R10.backups_again", r10),
                   ("after.background_walk", background_walk), ("after.full_walk_off_the_critical_path", full_walk)])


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
    head_seq = int(state["h_archive"].split(":")[1])
    results, logs = {}, []
    u0_key = state["users"][0]["keys"][0]
    for mode, data, creds, refusal in (("A", "old data", "old credentials", r"(?i)access denied|accessdenied|invalidaccesskeyid|does not exist in our records|signaturedoesnotmatch|forbidden"),
                                       ("B", "old data", "valid credentials", r"behind the archive"),
                                       ("C", "empty volumes", "valid credentials", r"has archived nothing")):
        env = fence_env[creds]
        compose(PRIMARY, env, "down", "-v", "--remove-orphans", timeout=600, check=False)
        if data == "old data":
            compose(PRIMARY, env, "create", "postgres", timeout=600)
            run(["docker", "run", "--rm", "-v", "g14-old-host-postgres:/from:ro", "-v", f"{PRIMARY}_postgres:/to", "alpine", "sh", "-c",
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
            order_status, order_answer = fbx_request.signed(base, u0_key, "POST", "/v1/orders",
                                                            json.dumps({"client_id": 888_000_000 + ord(mode), "side": "buy", "price": state["resting_base"] - 9000, "lots": 1, "tif": "gtc"}).encode())
        except Exception as e:
            order_status, order_answer = 0, f"not listening: {e}"
        time.sleep(10)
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
    fence_iso = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(state["fence_at"]))
    pushed = aws_cli(fence_env["old credentials"], "s3api", "list-objects-v2", "--bucket", BACKUP_BUCKET, "--prefix", "pgbackrest/archive/",
                     "--query", f"Contents[?LastModified>'{fence_iso}'].Key", "--output", "json", check=False)
    old_timeline_pushes = [k_ for k_ in (json.loads(pushed.stdout or "[]") or []) if re.search(r"/00000001[0-9A-F]{16}-", k_)]
    items = archive_lines(fence_env["valid credentials"])
    bucket = {json.loads(l)["seq"]: l for l in items}
    archived_old = [(m, seq) for m, r in results.items() for seq, line in r.pop("old_rows") if bucket.get(int(seq)) == line]
    r9a = datetime_of(state["first_new"]["at"])
    (RIG / "evidence" / "fence-old-stack.log").write_text("\n".join(logs))
    refused = all(r["refusal_lines"] > 0 and r["order_status"] != 200 for r in results.values())
    stamp = lambda line: (re.search(r"\d{4}-\d\d-\d\dT[\d:.]+Z", line or "") or re.search("$", "")).group(0)
    after_restore = all(r["first_refusal"] and stamp(r["first_refusal"]) > r9a for r in results.values())
    ok = before == after and refused and not archived_old and after_restore and not old_timeline_pushes and pushed.returncode == 0
    record("fence.old_stack_restarted", t, 0 if ok else 1, generations_before=before, generations_after=after,
           old_rows_found_in_the_bucket=archived_old, old_timeline_wal_pushed_after_the_fence=old_timeline_pushes, first_new_order_at=r9a, refusals_after_the_restore=after_restore, modes=results,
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
           critical_path_seconds={k_: by[k_]["seconds"] for k_ in ("R5.restore_database", "R7.catch_up") if k_ in by},
           full_walk_seconds_per_thousand_records=round(by["after.full_walk_off_the_critical_path"]["seconds"] / (int(state["h_archive"].split(":")[1]) / 1000), 3)
           if state.get("h_archive") and "after.full_walk_off_the_critical_path" in by else None)


def phase_evidence():
    state = load()
    keep = {k_: v for k_, v in state.items() if k_ not in ("users", "revoked", "late")}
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
    subprocess.run(["docker", "network", "rm", NETWORK], capture_output=True)


def main():
    phase = sys.argv[1] if len(sys.argv) > 1 else ""
    phases = {"up": phase_up, "seed": phase_seed, "grow": phase_grow, "traffic": phase_traffic_and_disaster, "restore": phase_restore,
              "fence": phase_fence, "measure": phase_measure, "evidence": phase_evidence, "clean": phase_clean}
    if phase not in phases:
        sys.exit(f"usage: rehearsal.py {'|'.join(phases)}")
    phases[phase]()


if __name__ == "__main__":
    main()
