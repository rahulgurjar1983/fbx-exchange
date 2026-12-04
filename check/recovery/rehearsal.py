import json
import os
import random
import re
import secrets
import shutil
import subprocess
import sys
import threading
import time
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


def stack_env(secrets_dir, invites_dir):
    e = {k_: v for k_, v in os.environ.items() if not k_.startswith(("FBX_", "AWS_", "PGBACKREST_"))}
    e.update({
        "FBX_SECRETS": str(secrets_dir), "FBX_INVITES_DIR": str(invites_dir), "FBX_ENVIRONMENT": "certification",
        "FBX_RETENTION_DAYS": "1", "FBX_ARCHIVE_EXPIRY_DAYS": "2", "FBX_SEAL_INTERVAL_MS": "500",
        "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "",
        "FBX_TAG": "g14", "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc"),
        "FBX_RIG_NETWORK": NETWORK, "FBX_RIG_DIR": str(RIG),
        "FBX_DATABASE_BACKUP_BUCKET": BACKUP_BUCKET, "FBX_DATABASE_BACKUP_REGION": "us-west-2",
        "FBX_DATABASE_BACKUP_ENDPOINT": "dbbackup",
    })
    return e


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


def seal_env(env, state):
    secret = (RIG / "s3" / "dbbackup.env").read_text().split("=", 1)[1].strip()
    return {**env, "AWS_ACCESS_KEY_ID": "fbx-backup", "AWS_SECRET_ACCESS_KEY": secret, "AWS_REGION": "us-west-2",
            "FBX_S3_ENDPOINT": f"https://127.0.0.1:{state['dbbackup_port']}", "FBX_S3_CA": str(RIG / "s3" / "certs" / "public.crt"),
            "AWS_CA_BUNDLE": str(RIG / "s3" / "certs" / "public.crt"), "FBX_POSTGRES_IMAGE": "fbx-postgres:g14"}


def phase_up():
    state = load()
    t = start()
    if RIG.exists() and any(p.name not in ("rehearsal.log",) for p in RIG.iterdir()):
        raise RuntimeError(f"{RIG} is not empty: run clean first")
    RIG.mkdir(parents=True, exist_ok=True)
    for d in ("owner", "s3/certs", "primary", "old-host", "restored", "keys", "evidence"):
        (RIG / d).mkdir(parents=True, exist_ok=True)
    run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "3", "-subj", "/CN=dbbackup",
         "-addext", "subjectAltName=DNS:dbbackup,IP:127.0.0.1", "-keyout", str(RIG / "s3/certs/private.key"),
         "-out", str(RIG / "s3/certs/public.crt")])
    os.chmod(RIG / "s3/certs/private.key", 0o644)
    (RIG / "s3/dbbackup.env").write_text(f"MINIO_ROOT_PASSWORD={secrets.token_hex(16)}\n")
    run([str(DEPLOY / "make-secrets.sh"), str(RIG / "primary" / "secrets")])
    (RIG / "primary" / "invites").mkdir()
    (RIG / "primary" / "invites" / "invites").write_text("")
    backup_secret = (RIG / "s3" / "dbbackup.env").read_text().split("=", 1)[1].strip()
    with (RIG / "primary" / "secrets" / "pgbackrest.env").open("a") as f:
        f.write(f"PGBACKREST_REPO1_S3_KEY=fbx-backup\nPGBACKREST_REPO1_S3_KEY_SECRET={backup_secret}\nPGBACKREST_REPO1_S3_KEY_TYPE=shared\n"
                "PGBACKREST_REPO1_S3_URI_STYLE=path\nPGBACKREST_REPO1_STORAGE_PORT=9000\nPGBACKREST_REPO1_STORAGE_VERIFY_TLS=n\n")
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
    s3env = {**stack_env(RIG / "s3" / "secrets", RIG / "primary" / "invites")}
    s3_compose(s3env, "up", "-d", "--wait", "minio", "dbbackup")
    s3_compose(s3env, "run", "--rm", "storage")
    state["dbbackup_port"] = int(s3_compose(s3env, "port", "dbbackup", "9000").stdout.strip().rsplit(":", 1)[1])
    aws_cli(env, "s3api", "create-bucket", "--bucket", BACKUP_BUCKET, "--object-lock-enabled-for-bucket")
    aws_cli(env, "s3api", "put-object-lock-configuration", "--bucket", BACKUP_BUCKET, "--object-lock-configuration",
            '{"ObjectLockEnabled":"Enabled","Rule":{"DefaultRetention":{"Mode":"COMPLIANCE","Days":1}}}')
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
        status, answer = pil.v1(stack, c, "POST", "/v1/orders",
                                {"client_id": cid, "side": "buy", "price": resting_base - 1000 * n, "lots": 1, "tif": "gtc"})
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
    record("seed", t, 0, users=len(users), keys=sum(len(u["keys"]) for u in users), revoked=len(revoked))
    t = start()
    r = run([str(DEPLOY / "recovery" / "seal-secrets.sh"), str(RIG / "primary" / "secrets"), str(RIG / "owner" / "recipients"),
             BACKUP_BUCKET], env=seal_env(env, state))
    record("backup.seal", t, 0, out=r.stdout.strip())


class Driver:
    def __init__(self, base, users):
        self.base, self.users = base, users
        self.lock = threading.Lock()
        self.acked = []
        self.failures = 0
        self.attempts = 0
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
                status, answer = fbx_request.signed(self.base, key, "POST", "/v1/orders", body)
            except Exception as e:
                status, answer = 0, str(e)
            with self.lock:
                self.attempts += 1
                if status == 200 and isinstance(answer, dict) and answer.get("reply") == "accepted":
                    self.acked.append({"account": user["account"], "client_id": cid, "order": answer["order"],
                                       "gen": answer["watermark"]["gen"], "seq": answer["watermark"]["seq"], "sent": started, "at": now()})
                    self.last_ok = now()
                elif status not in (409, 429):
                    self.failures += 1
            if tif == "gtc" and status == 200 and isinstance(answer, dict) and answer.get("reply") == "accepted" and rnd.random() < 0.7:
                try:
                    fbx_request.signed(self.base, key, "DELETE", f"/v1/orders/{answer['order']}")
                except Exception:
                    pass
            time.sleep(rnd.uniform(0.05, 0.25))

    def start(self):
        self.price = try_host.coinbase_ticks()
        self.threads = []
        for n, user in enumerate(self.users):
            for m, key in enumerate(user["keys"]):
                th = threading.Thread(target=self.worker, args=(user, key, 1 + n * 10 + m), daemon=True)
                th.start()
                self.threads.append(th)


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
    td = start()
    run(["docker", "compose", "-p", PRIMARY, *files(), "kill"], env=env, timeout=300)
    disaster_at = now()
    driver.stop.set()
    for th in driver.threads:
        th.join(timeout=60)
    acked_before = [a for a in driver.acked if a["at"] <= disaster_at]
    compose(PRIMARY, env, "down", "-v", "--remove-orphans", timeout=600)
    shutil.rmtree(RIG / "primary" / "secrets")
    left = run(["docker", "volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={PRIMARY}"]).stdout.split()
    (RIG / "evidence" / "acked.json").write_text(json.dumps(acked_before))
    last = max(acked_before, key=lambda a: a["seq"]) if acked_before else None
    state.update({"disaster_at": disaster_at, "last_acked": last, "acked_count": len(acked_before)})
    save(state)
    record("disaster", td, 0, killed_at=utc(disaster_at), volumes_left=left, secrets_left=(RIG / "primary" / "secrets").exists(),
           acked=len(acked_before), last_acked_seq=last and last["seq"])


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
    return stack_env(RIG / "restored" / "secrets", RIG / "primary" / "invites")


def compose_text(project):
    return " ".join(["-p", project, *files()])


def phase_restore():
    state = load()
    env = restored_env()
    t = start()
    new_secret = secrets.token_hex(24)
    records_mc(env, "admin", "user", "add", "r", "fbx-exchange", new_secret)
    state["rotated_s3_secret"] = new_secret
    save(state)
    record("R1.fence", t, 0, how="records MinIO user fbx-exchange secret rotated (rig stand-in for revoking the writer role's sessions)")
    t = start()
    root = [l.split("=", 1)[1] for l in (RIG / "s3" / "secrets" / "minio.env").read_text().splitlines() if l.startswith("MINIO_ROOT_PASSWORD=")][0]
    walk = run(["docker", "run", "--rm", "--network", NETWORK, "-e", "FBX_BUCKET=fbx-journal", "-e", "AWS_ENDPOINT_URL=http://minio:9000",
                "-e", "FBX_S3_PATH_STYLE=1", "-e", "AWS_ACCESS_KEY_ID=fbx", "-e", f"AWS_SECRET_ACCESS_KEY={root}", "-e", "AWS_REGION=us-east-1",
                "fbx-exchange:g14", "check-records"], env=env, check=False, timeout=3600)
    (RIG / "evidence" / "R2-check-records.txt").write_text(walk.stdout + walk.stderr)
    end = re.search(r"^end: (\S+) (\S+)$", walk.stdout, re.M)
    h_archive = end and f"{end.group(1)}:{end.group(2)}"
    state["h_archive"] = h_archive
    save(state)
    record("R2.archive_head", t, walk.returncode, h_archive=h_archive, walk=walk.stdout.strip()[-400:])
    t = start()
    if (RIG / "restored" / "secrets").exists():
        raise RuntimeError("restored secrets already exist")
    left = run(["docker", "volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={RESTORED}"]).stdout.split()
    record("R3.new_stack", t, 0 if not left else 1, volumes=left)
    t = start()
    r = run([str(DEPLOY / "recovery" / "unseal-secrets.sh"), BACKUP_BUCKET, "newest", str(RIG / "owner" / "identity"),
             str(RIG / "restored" / "secrets")], env=seal_env(env, state), check=False)
    expected = "unsealed secrets/" in r.stdout and (RIG / "restored" / "secrets" / "master_key").exists()
    record("R4.unseal", t, 0 if r.returncode == 0 and expected else 1, out=(r.stdout + r.stderr).strip()[-400:])
    if r.returncode or not expected:
        raise RuntimeError("R4 failed")
    for name, key in (("exchange.env", "AWS_SECRET_ACCESS_KEY"), ("storage.env", "FBX_S3_SECRET")):
        path = RIG / "restored" / "secrets" / name
        path.write_text("".join(f"{key}={new_secret}\n" if l.startswith(key + "=") else l + "\n" for l in path.read_text().splitlines()))
    t = start()
    r = run([str(DEPLOY / "recovery" / "restore-database.sh"), "newest"], env={**env, "FBX_COMPOSE": compose_text(RESTORED)},
            check=False, timeout=7200)
    said = r.stdout + r.stderr
    expected = "restore command end: completed successfully" in said and "restored into" in said
    record("R5.restore_database", t, 0 if r.returncode == 0 and expected else 1, script_rc=r.returncode, out=said.strip()[-600:])
    if r.returncode or not expected:
        raise RuntimeError("R5 failed")
    t = start()
    compose(RESTORED, env, "up", "-d", "postgres", timeout=1800)
    deadline = now() + 600
    while now() < deadline:
        r = compose(RESTORED, env, "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-c", "SELECT pg_is_in_recovery()", check=False)
        if r.stdout.strip() == "f":
            break
        time.sleep(2)
    held = compose(RESTORED, env, "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-d", "journal", "-c",
                   "SELECT max(seq) FROM journal", check=False)
    record("R6.postgres", t, 0 if r.stdout.strip() == "f" and held.returncode == 0 else 1, in_recovery=r.stdout.strip(),
           journal_head=held.stdout.strip(), journal_error=held.stderr.strip()[-200:])
    if r.stdout.strip() != "f" or held.returncode != 0:
        raise RuntimeError("R6 stop line: PostgreSQL did not leave recovery")
    t = start()
    compose(RESTORED, env, "run", "--rm", "install", timeout=1800)
    check = compose(RESTORED, env, "run", "--rm", "--no-deps", "-T", "exchange", "restore", "check", check=False, timeout=3600)
    catch = compose(RESTORED, env, "run", "--rm", "--no-deps", "-T", "exchange", "restore", "catch-up", check=False, timeout=7200)
    after = json.loads(catch.stdout.strip().splitlines()[-1]) if catch.returncode in (0, 4) and catch.stdout.strip() else {}
    state["restored_head"] = after.get("head")
    save(state)
    record("R7.catch_up", t, catch.returncode, check_rc=check.returncode, check=check.stdout.strip()[-500:],
           catch_up=catch.stdout.strip()[-500:], stderr=(check.stderr + catch.stderr)[-500:], head_equals_archive=after.get("head") == h_archive)
    if catch.returncode not in (0, 4) or after.get("head") != h_archive:
        raise RuntimeError("R7 stop line: catch-up refused or its head is not the archive's")
    t = start()
    proof = run([str(DEPLOY / "recovery" / "prove-accounts.sh")], env={**env, "FBX_COMPOSE": compose_text(RESTORED)}, check=False, timeout=1800)
    (RIG / "evidence" / "R8-prove-accounts.txt").write_text(proof.stdout + proof.stderr)
    owners = {}
    for line in proof.stdout.splitlines():
        parts = line.split()
        if parts[:1] == ["account"] and len(parts) >= 6:
            owners[parts[1]] = {"identity": parts[3], "kratos": parts[5], "balances": parts[7:]}
    expected = {u["account"]: u["identity"] for u in state["users"]}
    wrong = [a for a, i in expected.items() if owners.get(a, {}).get("identity") != i or owners.get(a, {}).get("kratos") != "yes"]
    state["r8_owners"] = owners
    save(state)
    record("R8.prove", t, 0 if proof.returncode == 0 and "PASS" in proof.stdout and not wrong else 1, script_rc=proof.returncode,
           accounts=len(owners), users_with_wrong_owner=wrong, tail=proof.stdout.strip()[-300:])
    t = start()
    compose(RESTORED, env, "up", "-d", "--wait", "front", "mailpit", timeout=2400)
    stack = stack_handle(RESTORED, env, RIG / "primary" / "invites" / "invites")
    results = {"signed_in": 0, "keys_ok": 0, "revoked_refused": 0, "resting_present": 0, "users": len(state["users"])}
    problems = []
    served = {}
    for user in state["users"]:
        status, open_orders = fbx_request.signed(stack.base, user["keys"][0], "GET", "/v1/orders/open")
        ids = {o.get("id") for o in (open_orders.get("orders") or [])} if isinstance(open_orders, dict) else set()
        results["resting_present"] += sum(1 for r in user["resting"] if r["order"] in ids)
        status, balance = fbx_request.signed(stack.base, user["keys"][0], "GET", "/v1/balance")
        (RIG / "evidence" / f"served-{user['label']}.json").write_text(json.dumps({"balance": balance, "open": open_orders}, sort_keys=True))
        served[user["account"]] = balance
    body = json.dumps({"client_id": 777_000_001, "side": "buy", "price": state["resting_base"] - 5000, "lots": 1, "tif": "gtc"}).encode()
    status, answer = fbx_request.signed(stack.base, state["users"][0]["keys"][0], "POST", "/v1/orders", body)
    first_new = answer if isinstance(answer, dict) else {"raw": str(answer)}
    state["first_new"] = {"status": status, **first_new, "at": now()}
    save(state)
    record("R9a.first_new_order", t, 0 if status == 200 and first_new.get("reply") == "accepted" else 1, answer=state["first_new"])
    t = start()
    for user in state["users"]:
        c, status, _ = pil.password_login(stack, user["address"], user["password"])
        status, who, user["step"] = pil.second_factor(c, user["secret"], user["step"])
        if status == 200 and who.get("authenticator_assurance_level") == "aal2":
            results["signed_in"] += 1
        else:
            problems.append(f"{user['label']} sign-in {status}")
        for key in user["keys"]:
            status, balance = fbx_request.signed(stack.base, key, "GET", "/v1/balance")
            if status == 200:
                results["keys_ok"] += 1
            else:
                problems.append(f"{user['label']} key {status}")
    for key in state["revoked"]:
        status, _ = fbx_request.signed(stack.base, key, "GET", "/v1/balance")
        results["revoked_refused"] += status == 401
    ok = (results["signed_in"] == results["users"] and results["revoked_refused"] == len(state["revoked"])
          and results["resting_present"] == 2 * results["users"])
    record("R9.serve", t, 0 if ok else 1, problems=problems[:20], **results)
    t = start()
    mark = first_new.get("watermark") or {}
    archived, holder = False, None
    deadline = now() + 60
    while now() < deadline and not archived and mark:
        listing = records_mc(env, "ls", f"r/fbx-journal/{mark['gen']}/").stdout.split()
        firsts = sorted(int(w.rstrip("/")) for w in listing if re.fullmatch(r"\d{20}", w.rstrip("/")))
        candidates = [f for f in firsts if f <= mark["seq"]]
        if candidates:
            holder = f"{mark['gen']}/{candidates[-1]:020d}"
            body_text = records_mc(env, "cat", f"r/fbx-journal/{holder}").stdout
            archived = any(json.loads(l).get("seq") == mark["seq"] for l in body_text.rstrip("\n").split("\n")[:-1])
        if not archived:
            time.sleep(2)
    record("R9b.first_order_archived", t, 0 if archived else 1, segment=holder, order_watermark=mark)
    t = start()
    items = archive_lines(env)
    import hashlib
    cut = [l for l in items if json.loads(l)["seq"] <= int(h_archive.split(":")[1])] if h_archive else []
    copied_head = f"{json.loads(cut[-1])['gen']}:{json.loads(cut[-1])['seq']}:{hashlib.sha256(cut[-1].encode()).hexdigest()}" if cut else None
    fails, names = oracle(cut)
    acked = json.loads((RIG / "evidence" / "acked.json").read_text())
    head_seq = int(state["restored_head"].split(":")[1]) if state.get("restored_head") else 0
    missing = [a for a in acked if a["seq"] > head_seq]
    by_seq = {json.loads(l)["seq"]: json.loads(l) for l in cut}
    unmatched = sum(1 for a in acked if by_seq.get(a["seq"]) is None or by_seq[a["seq"]]["gen"] != a["gen"] or by_seq[a["seq"]]["account"] != a["account"])
    equal, differ = 0, []
    for user in state["users"]:
        balance = served.get(user["account"])
        mark = balance.get("watermark", {}) if isinstance(balance, dict) else {}
        balances = balances_at(items, int(mark.get("seq", 0)))
        want = {asset: balances.get((user["account"], asset)) for asset in ("BTC", "USDT")}
        same = isinstance(balance, dict) and all(
            v is not None and str(balance.get(f"{asset.lower()}_available")) == str(v["available"])
            and str(balance.get(f"{asset.lower()}_reserved")) == str(v["reserved"]) for asset, v in want.items())
        equal += same
        if not same:
            differ.append({"user": user["label"], "served": balance, "journal": want})
    (RIG / "evidence" / "balance-differences.json").write_text(json.dumps(differ, sort_keys=True))
    at_head = balances_at(items, int(h_archive.split(":")[1]))
    r8_differ = []
    for account, owner in state.get("r8_owners", {}).items():
        for entry in owner["balances"]:
            asset, values = entry.split("=", 1)
            available, reserved = values.split("/")
            want = at_head.get((account, asset))
            if want is None or (want["available"], want["reserved"]) != (available, reserved):
                r8_differ.append({"account": account, "asset": asset, "r8": values, "archive": want})
    (RIG / "evidence" / "r8-balance-differences.json").write_text(json.dumps(r8_differ, sort_keys=True))
    ok = (not missing and not unmatched and fails == 0 and equal == len(state["users"]) and copied_head == h_archive
          and not r8_differ and state.get("r8_owners"))
    record("P.archive_proofs", t, 0 if ok else 1, archive_records=len(cut), excluded_checks=sorted(NOT_FOR_LIVE_JOURNALS), copied_head_equals_walk=copied_head == h_archive,
           oracle_fails=fails, oracle_failed_checks=names, acked=len(acked), acked_past_head=len(missing), acked_without_record=unmatched,
           balances_equal=equal, users=len(state["users"]), r8_balances_differ=len(r8_differ))
    t = start()
    r = run([str(DEPLOY / "database-backup.sh"), "full"], env={**env, "FBX_POSTGRES_CONTAINER": f"{RESTORED}-postgres-1"}, check=False, timeout=3600)
    s = run([str(DEPLOY / "recovery" / "seal-secrets.sh"), str(RIG / "restored" / "secrets"), str(RIG / "owner" / "recipients"),
             BACKUP_BUCKET], env=seal_env(env, state), check=False)
    record("R10.backups_again", t, r.returncode or s.returncode, backup=r.stdout[-300:] + r.stderr[-300:], seal=s.stdout.strip())


def phase_fence():
    state = load()
    t = start()
    env = stack_env(RIG / "old-host" / "secrets", RIG / "primary" / "invites")
    generations = lambda: sorted(w.rstrip("/") for w in records_mc(env, "ls", "r/fbx-journal").stdout.split() if re.fullmatch(r"[0-9a-f]{32}/", w))
    before = generations()
    compose(PRIMARY, env, "up", "-d", "postgres", "databases", "kratos-database", "kratos-migrate", "kratos", "mailpit", timeout=1800, check=False)
    one = compose(PRIMARY, env, "up", "-d", "--wait", "exchange", timeout=600, check=False)
    deadline = now() + 180
    while now() < deadline and not re.search(r"Access Denied|InvalidAccessKeyId|SignatureDoesNotMatch|has archived nothing",
                                               compose(PRIMARY, env, "logs", "--no-color", "exchange", check=False).stdout):
        time.sleep(5)
    logs_one = compose(PRIMARY, env, "logs", "--no-color", "install", "exchange", check=False).stdout
    compose(PRIMARY, env, "stop", "exchange", timeout=300, check=False)
    exchange_env = RIG / "old-host" / "secrets" / "exchange.env"
    exchange_env.write_text("".join(f"AWS_SECRET_ACCESS_KEY={state['rotated_s3_secret']}\n" if l.startswith("AWS_SECRET_ACCESS_KEY=") else l + "\n"
                                    for l in exchange_env.read_text().splitlines()))
    compose(PRIMARY, env, "up", "-d", "--wait", "exchange", timeout=600, check=False)
    deadline = now() + 180
    while now() < deadline and "has archived nothing" not in compose(PRIMARY, env, "logs", "--no-color", "exchange", check=False).stdout:
        time.sleep(5)
    logs_two = compose(PRIMARY, env, "logs", "--no-color", "exchange", check=False).stdout
    compose(PRIMARY, env, "down", "-v", "--remove-orphans", timeout=600, check=False)
    after = generations()
    refused_auth = "Access Denied" in logs_one or "InvalidAccessKeyId" in logs_one or "SignatureDoesNotMatch" in logs_one or one.returncode != 0
    refused_empty = "has archived nothing" in logs_two
    (RIG / "evidence" / "fence-old-stack.log").write_text(logs_one + "\n----- with the rotated key -----\n" + logs_two)
    record("fence.old_stack_restarted", t, 0 if before == after and refused_empty else 1, generations_before=before, generations_after=after,
           old_credentials_refused=refused_auth, empty_journal_refused_with_valid_credentials=refused_empty)


def phase_measure():
    state = load()
    steps = [json.loads(l) for l in STEPS.read_text().splitlines()]
    by = {s["step"]: s for s in steps}
    rto = state["first_new"]["at"] - state["disaster_at"] if state.get("first_new") else None
    last = state.get("last_acked")
    record("measure", start(), 0, rto_seconds=rto and round(rto, 1), acked_before_disaster=state.get("acked_count"),
           last_acked=last and f"{last['gen']}:{last['seq']}", restored_head=state.get("restored_head"), h_archive=state.get("h_archive"),
           step_seconds={k_: v["seconds"] for k_, v in by.items() if k_.startswith("R")})


def phase_evidence():
    state = load()
    keep = {k_: v for k_, v in state.items() if k_ not in ("users", "revoked", "rotated_s3_secret")}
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
    phases = {"up": phase_up, "seed": phase_seed, "traffic": phase_traffic_and_disaster, "restore": phase_restore,
              "fence": phase_fence, "measure": phase_measure, "evidence": phase_evidence, "clean": phase_clean}
    if phase not in phases:
        sys.exit(f"usage: rehearsal.py {'|'.join(phases)}")
    phases[phase]()


if __name__ == "__main__":
    main()
