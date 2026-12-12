import calendar
import hashlib
import ipaddress
import json
import os
import pathlib
import shutil
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import fbx_request

ROOT = pathlib.Path(__file__).resolve().parent.parent
REGION = "ap-southeast-2"
ENDPOINT = "169.254.169.123"
SERVER_LINE = f"server {ENDPOINT} prefer iburst minpoll 4 maxpoll 4"
MAX_ERROR_NS = 1_000_000
INTERVAL_US = 60_000_000
FAUCET_SATS = 10_000_000
FAUCET_MICROS = 10_000_000_000
TAKER_FEE_MICROS = 4_000
LOT_SATS = 10_000
DEPLOYED = ["compose.yaml", "aws/compose.cert.yaml", "aws/Caddyfile.cert"]
SERVICES = {"exchange": "fbx-exchange", "front": "fbx-front", "minio": "fbx-minio"}
CONFIG = pathlib.Path(os.environ.get("FBX_TRY_CONFIG", pathlib.Path.home() / ".config/fbx"))
TOOLS = ["ssh", "aws", "curl", "git", "node"]
PAGE_HEADERS = {"x-content-type-options": "nosniff", "referrer-policy": "no-referrer", "cache-control": "no-cache",
                "strict-transport-security": "max-age=31536000"}
PAGE_CSP = ["default-src 'self'", "frame-ancestors 'none'", "form-action 'none'", "object-src 'none'", "base-uri 'none'"]
PAGE_SIGN = r"""
import { pathToFileURL } from "node:url";
const v = JSON.parse(await new Promise((done) => { let t = ""; process.stdin.on("data", (c) => { t += c; }); process.stdin.on("end", () => done(t)); }));
const m = await import(pathToFileURL(v.module).href);
process.stdout.write(await m.sign(v.secret, v.generation, v.timestamp, v.nonce, v.method, v.target, v.body));
"""
HOST_TOOLS = ["python3", "chronyc", "sha256sum", "docker", "sshd", "systemctl"]
REPOSITORIES = ["fbx-exchange", "fbx-front", "fbx-chrony", "fbx-minio", "fbx-postgres"]
DOCKER_NETWORKS = ["10.231.0.0/24", "10.231.1.0/24"]
CHRONY_RANGES = sorted(DOCKER_NETWORKS + ["172.20.0.0/24", "172.20.1.0/24"])


def fail(what):
    print(f"FAIL: {what}", file=sys.stderr)
    sys.exit(1)


def run(args, stdin=None):
    try:
        out = subprocess.run(args, input=stdin, capture_output=True, check=False, timeout=300)
    except subprocess.TimeoutExpired:
        fail(f"{args[0]} {args[1] if len(args) > 1 else ''} did not finish in 300 s")
    if out.returncode != 0:
        fail(f"{args[0]} {args[1] if len(args) > 1 else ''} exited {out.returncode}: {out.stderr.decode(errors='replace')[-400:]}")
    return out.stdout.decode()


def ssh(host, command, stdin=None):
    return run(
        [
            "ssh",
            "-i", str(CONFIG / "try-host-ssh"),
            "-o", f"UserKnownHostsFile={CONFIG / 'try-host-known_hosts'}",
            "-o", "StrictHostKeyChecking=yes",
            "-o", "BatchMode=yes",
            "-o", "ConnectTimeout=10",
            "-o", "ServerAliveInterval=5",
            "-o", "ServerAliveCountMax=3",
            "-o", "ControlMaster=auto",
            "-o", f"ControlPath={CONFIG / 'try-host-%C'}",
            "-o", "ControlPersist=120s",
            *(["-o", f"ProxyCommand={os.environ['FBX_TRY_SSH_PROXY']}"] if os.environ.get("FBX_TRY_SSH_PROXY") else []),
            f"admin@{host}",
            command,
        ],
        stdin,
    )


def aws(*args):
    return json.loads(run(["aws", "--region", REGION, "--output", "json", *args]))


def journal(host, sql):
    return ssh(host, f"sudo docker exec -i fbx-postgres-1 psql -U postgres -d journal -AtX -v ON_ERROR_STOP=1 -c {json.dumps(sql)}")


def records_after(host, seq):
    lines = journal(host, f"SELECT line FROM journal WHERE seq > {int(seq)} ORDER BY seq").splitlines()
    return [json.loads(line) for line in lines if line]


def head(host):
    return int(journal(host, "SELECT coalesce(max(seq), 0) FROM journal").strip())


def serving(host):
    status, markets = fbx_request.call(f"https://{host}", "GET", "/v1/markets")
    if status != 200 or markets.get("market") != "BTC/USDT":
        fail(f"/v1/markets over verified TLS answered {status}: {markets}")
    redirect = run(["curl", "-sS", "-o", "/dev/null", "-w", "%{http_code} %{redirect_url}", f"http://{host}/v1/markets"]).split()
    if len(redirect) != 2 or redirect[0] not in ("301", "302", "307", "308") or redirect[1] != f"https://{host}/v1/markets":
        fail(f"HTTP on 80 does not redirect to HTTPS: {redirect}")
    print(f"PASS: /v1/markets answers over verified TLS for {host}, and HTTP on 80 redirects to HTTPS")


def served_certificate(host):
    return hashlib.sha256(ssl.PEM_cert_to_DER_cert(ssl.get_server_certificate((host, 443)))).hexdigest()


def answers_again(host, what):
    deadline = time.monotonic() + 90
    while True:
        try:
            status, _ = fbx_request.call(f"https://{host}", "GET", "/v1/markets")
        except OSError:
            status = None
        if status == 200 and time.monotonic() <= deadline:
            return
        if time.monotonic() > deadline:
            fail(f"after {what}, /v1/markets answered {status} for 90 s")
        time.sleep(3)


def survives_a_restart(host):
    before = served_certificate(host)
    ssh(host, "sudo docker restart fbx-exchange-1")
    answers_again(host, "the exchange restarted")
    ssh(host, "sudo docker restart fbx-front-1")
    answers_again(host, "the front restarted")
    if served_certificate(host) != before:
        fail("the front serves another certificate after a restart: its ACME state did not persist")
    owner = ssh(host, "sudo docker inspect --format '{{.HostConfig.NetworkMode}}' fbx-exchange-1 fbx-front-1").split()
    holder = ssh(host, "sudo docker inspect --format '{{.Id}}' fbx-net-1").strip()
    if owner != [f"container:{holder}"] * 2:
        fail(f"the exchange and the front do not share the holder's network namespace: {owner}")
    print("PASS: after the exchange restarts the front serves again through the holder's namespace, and after the front restarts it serves the same certificate")


def provenance(host, commit):
    on_main = subprocess.run(["git", "-C", str(ROOT), "merge-base", "--is-ancestor", commit, "origin/main"], check=False).returncode == 0
    if not on_main:
        here = run(["git", "-C", str(ROOT), "rev-parse", "HEAD"]).strip()
        dirty = run(["git", "-C", str(ROOT), "status", "--porcelain"]).strip()
        if here != commit or dirty:
            fail(f"{commit[:12]} is neither on origin/main nor this clean checkout's HEAD")
    for name in DEPLOYED:
        want = hashlib.sha256(subprocess.run(["git", "-C", str(ROOT), "show", f"{commit}:deploy/{name}"], capture_output=True, check=True).stdout).hexdigest()
        got = ssh(host, f"sha256sum /opt/fbx/deploy/{pathlib.Path(name).name}").split()[0]
        if got != want:
            fail(f"the host's {pathlib.Path(name).name} is not deploy/{name} at {commit[:12]}")
    print(f"PASS: the host's Compose files and Caddyfile are those of {commit[:12]} ({'on main' if on_main else 'the reviewed head'})")


def images(host, commit):
    account = aws("sts", "get-caller-identity")["Account"]
    registry = f"{account}.dkr.ecr.{REGION}.amazonaws.com"
    for service, repository in SERVICES.items():
        found = aws("ecr", "describe-images", "--repository-name", repository, "--image-ids", f"imageTag={commit}")
        digest = found["imageDetails"][0]["imageDigest"]
        want = f"{registry}/{repository}@{digest}"
        got = ssh(host, f"sudo docker inspect --format '{{{{.Config.Image}}}}' fbx-{service}-1").strip()
        if got != want:
            fail(f"{service} runs {got}, not {want}")
        state = ssh(host, f"sudo docker inspect --format '{{{{.State.Status}}}}' fbx-{service}-1").strip()
        if state != "running":
            fail(f"{service} is {state}")
    print(f"PASS: exchange, front and minio run, each from its ECR digest at {commit[:12]}")


def environment(host):
    wanted = ["FBX_ENVIRONMENT=certification", f"FBX_SEAL_INTERVAL_MS={INTERVAL_US // 1000}", "FBX_BACKUP_POSITION=primary"]
    for line in wanted:
        count = ssh(host, f"sudo docker inspect --format '{{{{range .Config.Env}}}}{{{{println .}}}}{{{{end}}}}' fbx-exchange-1 | grep -cxF {json.dumps(line)} || true").strip()
        if count != "1":
            fail(f"the exchange's settings do not hold {line}")
    print("PASS: the exchange runs in certification with a one-minute seal interval")


def error_ns(tracking):
    fields = tracking.strip().split(",")
    if len(fields) != 14:
        fail(f"a tracking line of {len(fields)} fields")
    if fields[13] != "Normal":
        fail(f"leap status {fields[13]!r}")
    ns = lambda v: abs(round(float(v) * 1e9))
    return ns(fields[4]) + ns(fields[11]) + -(-ns(fields[10]) // 2)


def one_source(where, config, sources):
    lines = [l.strip() for l in config.splitlines() if l.strip() and not l.strip().startswith(("#", "!"))]
    servers = [l for l in lines if l.split()[0] in ("server", "pool", "peer", "refclock", "leapsectz", "sourcedir", "confdir", "include")]
    if servers != [SERVER_LINE]:
        fail(f"{where}'s chrony configuration has sources {servers}, not only {SERVER_LINE!r}")
    rows = [r.split(",") for r in sources.splitlines() if r]
    if len(rows) != 1 or rows[0][2] != ENDPOINT or rows[0][1] != "*":
        fail(f"{where}'s chrony is not synchronised to {ENDPOINT} alone: {rows}")


def clock(host):
    one_source("the host", ssh(host, "cat /etc/chrony/chrony.conf"), ssh(host, "chronyc -n -c sources"))
    host_error = error_ns(ssh(host, "chronyc -c tracking"))
    settings = ssh(host, "sudo docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' fbx-exchange-1 | grep -E '^FBX_CHRONY_(HOST|PORT)=' || true").split()
    if sorted(settings) != ["FBX_CHRONY_HOST=host.docker.internal", "FBX_CHRONY_PORT=323"]:
        fail(f"the exchange does not read the host's chrony: {settings}")
    seen = "sudo docker exec fbx-exchange-1 /usr/local/bin/fbx-chronyc"
    rows = [r.split(",") for r in ssh(host, f"{seen} -n -c sources").splitlines() if r]
    if len(rows) != 1 or rows[0][2] != ENDPOINT or rows[0][1] != "*":
        fail(f"the chrony the exchange reads is not synchronised to {ENDPOINT} alone: {rows}")
    exchange_error = error_ns(ssh(host, f"{seen} -c tracking"))
    running = ssh(host, "sudo docker ps --format '{{.Image}} {{.Label \"com.docker.compose.service\"}}'").splitlines()
    if any("fbx-chrony" in r or r.endswith(" chrony") for r in running):
        fail("a chrony container runs on the try host, where the server reads the host's chrony")
    monitoring_only(host, ssh(host, "cat /etc/chrony/chrony.conf"))
    for where, error in (("the host", host_error), ("the chrony the exchange reads", exchange_error)):
        if error > MAX_ERROR_NS:
            fail(f"{where}'s chrony error is {error} ns, over 1 ms")
    print(f"PASS: the host's chrony takes {ENDPOINT} alone, synchronised with leap status Normal, the exchange reads it and may only monitor it, timesyncd is off, and no chrony container runs; errors {host_error} ns and {exchange_error} ns as read, under 1 ms")


def timesyncd_off(active, enabled):
    return active != "active" and enabled in ("", "masked", "disabled", "not-found")


def monitoring_only(host, config):
    lines = [l.split() for l in config.splitlines() if l.strip() and not l.strip().startswith(("#", "!"))]
    if any(l[0] in ("cmdkey", "keyfile", "allow", "deny", "cmddeny") for l in lines):
        fail(f"the host's chrony has a command key or serves time: {[l for l in lines if l[0] in ('cmdkey', 'keyfile', 'allow', 'deny', 'cmddeny')]}")
    allowed = [l[1] for l in lines if l[0] == "cmdallow" and len(l) == 2]
    if sorted(allowed) != CHRONY_RANGES or len(allowed) != len([l for l in lines if l[0] == "cmdallow"]):
        fail(f"the host's chrony takes commands from {allowed}, not the Docker networks {DOCKER_NETWORKS} and their old ranges alone {CHRONY_RANGES}")
    vpcs = [ipaddress.ip_network(v["CidrBlock"]) for v in aws("ec2", "describe-vpcs", "--filters", "Name=is-default,Values=true")["Vpcs"]]
    if not vpcs or any(ipaddress.ip_network(a).overlaps(v) for a in allowed for v in vpcs):
        fail(f"a chrony command range overlaps the VPC {vpcs}")
    for name, subnet in (("fbx_default", DOCKER_NETWORKS[0]), ("fbx_clock", DOCKER_NETWORKS[1])):
        got = ssh(host, f"sudo docker network inspect --format '{{{{range .IPAM.Config}}}}{{{{.Subnet}}}}{{{{end}}}}' {name}").strip()
        if got != subnet:
            fail(f"Docker network {name} is {got}, not {subnet}")
    probe = ssh(host, "sudo docker exec fbx-exchange-1 /usr/local/bin/fbx-chronyc add server 192.0.2.1 2>&1 || true")
    if "Not authorised" not in probe:
        fail(f"a configuration command from the exchange was not refused: {probe.strip()}")
    active = ssh(host, "systemctl is-active systemd-timesyncd 2>/dev/null || true").strip()
    enabled = ssh(host, "systemctl is-enabled systemd-timesyncd 2>/dev/null || true").strip()
    if not timesyncd_off(active, enabled):
        fail(f"systemd-timesyncd is {active} and {enabled}")


def micros(text):
    return calendar.timegm(time.strptime(text[:19], "%Y-%m-%dT%H:%M:%S")) * 1_000_000 + int(text[20:26])


def seals(host):
    base = head(host)
    deadline = time.monotonic() + 5 * INTERVAL_US / 1e6
    while True:
        records = records_after(host, base)
        sealed = [r for r in records if r["kind"] == "seal"]
        if len(sealed) >= 3:
            break
        if time.monotonic() > deadline:
            fail(f"{len(sealed)} seals in five minutes")
        time.sleep(10)
    skipped = [r for r in records if r["kind"] == "seal_skipped"]
    if skipped:
        fail(f"seals skipped: {[r['body'] for r in skipped]}")
    times = [micros(r["body"]["scheduled"]) for r in sealed]
    gaps = {b - a for a, b in zip(times, times[1:])}
    if gaps != {INTERVAL_US}:
        fail(f"seal times {gaps} microseconds apart, not one minute")
    samples = [r["body"]["error_ns"] for r in records if r["kind"] == "clock_sample"]
    outcomes = [r["body"]["clock_error_ns"] for r in records if r["kind"] == "outcome"]
    if not samples or max(samples) > MAX_ERROR_NS:
        fail(f"clock samples {samples}")
    if not outcomes or max(outcomes) > MAX_ERROR_NS:
        fail(f"outcome clock errors {outcomes}")
    print(f"PASS: {len(sealed)} seals one minute apart and none skipped; {len(samples)} clock samples and {len(outcomes)} outcomes all within 1 ms (worst {max(samples)} ns, {max(outcomes)} ns)")


def coinbase_ticks():
    request = urllib.request.Request(
        "https://api.exchange.coinbase.com/products/BTC-USDT/book?level=1",
        headers={"User-Agent": "fbx-try-host-check"},
    )
    with urllib.request.urlopen(request, timeout=10) as r:
        book = json.loads(r.read())
    bid, ask = float(book["bids"][0][0]), float(book["asks"][0][0])
    return round((bid + ask) / 2 * 100)


def make_key(host, keys):
    path = keys / f"{len(list(keys.iterdir()))}.json"
    line = ssh(host, "sudo docker exec fbx-exchange-1 fbx-exchange key create --account new --scope trade")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(line)
    return path, json.loads(line)["account"], json.loads(line)["id"]


def balances(base, key):
    status, answer = fbx_request.signed(base, key, "GET", "/v1/balance")
    if status != 200:
        fail(f"balance answered {status}: {answer}")
    return answer


def next_seal(host):
    base = head(host)
    deadline = time.monotonic() + 2 * INTERVAL_US / 1e6
    while not any(r["kind"] == "seal" for r in records_after(host, base)):
        if time.monotonic() > deadline:
            fail("no seal within two intervals")
        time.sleep(1)


def trading(host):
    base = f"https://{host}"
    start = head(host)
    with tempfile.TemporaryDirectory() as d:
        keys = pathlib.Path(d)
        os.chmod(keys, 0o700)
        (buyer, buyer_account, buyer_id), (seller, seller_account, seller_id) = make_key(host, keys), make_key(host, keys)
        if buyer_account == seller_account or buyer_id == seller_id:
            fail("the key command made one account or one key twice")
        for key in (buyer, seller):
            status, answer = fbx_request.signed(base, key, "POST", "/v1/faucet")
            if status != 200:
                fail(f"the faucet answered {status}: {answer}")
        price = coinbase_ticks()
        next_seal(host)
        placed = {}
        for key, side, account in ((buyer, "buy", buyer_account), (seller, "sell", seller_account)):
            order = json.dumps({"client_id": 1, "lots": 1, "price": price, "side": side, "tif": "gtc"}).encode()
            status, answer = fbx_request.signed(base, key, "POST", "/v1/orders", order)
            if status != 200 or answer.get("reply") != "accepted":
                fail(f"a {side} at {price} answered {status}: {answer}")
            placed[account] = answer["order"]
        deadline = time.monotonic() + 2 * INTERVAL_US / 1e6 + 30
        while True:
            fills = [r for r in records_after(host, start) if r["kind"] == "fill" and r["account"] in (buyer_account, seller_account)]
            if {f["account"] for f in fills} == {buyer_account, seller_account}:
                break
            if time.monotonic() > deadline:
                fail(f"no fill for both accounts within two intervals: {fills}")
            time.sleep(5)
        if len(fills) != 2:
            fail(f"{len(fills)} fill records for one lot each way: {fills}")
        filled = {f["account"]: f["body"] for f in fills}
        for account, body in filled.items():
            if body["order"] != placed[account]:
                fail(f"a fill for order {body['order']}, not the order {placed[account]} this check placed")
        records = records_after(host, start)
        first_fill = min(f["seq"] for f in fills)
        outcome = [r for r in records if r["kind"] == "outcome" and r["seq"] < first_fill][-1]["body"]
        if outcome["result"] != "clear" or outcome["volume"] != "1":
            fail(f"the batch traded {outcome.get('volume')} lots: other orders were on the book, so the two test orders were not shown to cross each other; run again when the book is quiet")
        cleared = filled[buyer_account]["price"]
        for account, body in filled.items():
            if body["price"] != cleared or body["lots"] != 1 or body["fee"] != TAKER_FEE_MICROS:
                fail(f"a fill of {body}, not 1 lot at {cleared} with a fee of {TAKER_FEE_MICROS}")
        want = {
            buyer: (FAUCET_SATS + LOT_SATS, FAUCET_MICROS - cleared - TAKER_FEE_MICROS),
            seller: (FAUCET_SATS - LOT_SATS, FAUCET_MICROS + cleared - TAKER_FEE_MICROS),
        }
        for key, (btc, usdt) in want.items():
            b = balances(base, key)
            got = (int(b["btc_available"]), int(b["usdt_available"]), int(b["btc_reserved"]), int(b["usdt_reserved"]), int(b["fee_reserved"]))
            if got != (btc, usdt, 0, 0, 0):
                fail(f"a balance of {got}, not {(btc, usdt, 0, 0, 0)}")
        for key, key_id in ((buyer, buyer_id), (seller, seller_id)):
            ssh(host, f"sudo docker exec fbx-exchange-1 fbx-exchange key revoke {key_id}")
            status, answer = fbx_request.signed(base, key, "GET", "/v1/balance")
            if status != 401:
                fail(f"a revoked key answered {status}: {answer}")
    print(f"PASS: two new accounts' keys claim the faucet; a buy and a sell sent in one batch cross each other, the batch's only trade, filling 1 lot each at {cleared} ticks, each paying {TAKER_FEE_MICROS} micro-USDT; each balance is the faucet credit moved by exactly that trade; both revoked keys are refused")


def page_signed(base, key_line, method, target):
    key = json.loads(key_line)
    status, markets = fbx_request.call(base, "GET", "/v1/markets")
    if status != 200:
        fail(f"/v1/markets answered {status}: {markets}")
    now_us = time.time_ns() // 1000
    vector = {"module": str(ROOT / "deploy" / "aws" / "try" / "sign.js"), "secret": key["secret"], "generation": markets["generation"],
              "timestamp": now_us // 1000, "nonce": now_us, "method": method, "target": target, "body": ""}
    signed = subprocess.run(["node", "--input-type=module", "-e", PAGE_SIGN], input=json.dumps(vector), capture_output=True, text=True, timeout=60, check=False)
    if signed.returncode != 0 or len(signed.stdout) != 64:
        fail(f"the page's sign.js did not sign under node: exit {signed.returncode}")
    return fbx_request.call(base, method, target, b"", {"fbx-key": key["id"], "fbx-generation": markets["generation"],
                            "fbx-timestamp": str(vector["timestamp"]), "fbx-nonce": str(now_us), "fbx-signature": signed.stdout})


def page_files(commit):
    listed = subprocess.run(["git", "-C", str(ROOT), "ls-tree", "--name-only", f"{commit}:deploy/aws/try"], capture_output=True, text=True, check=True).stdout
    names = sorted(listed.split())
    if "index.html" not in names:
        fail(f"deploy/aws/try at {commit[:12]} has no index.html")
    return names


def key_page(host, commit):
    base = f"https://{host}"
    context = ssl.create_default_context()
    files = page_files(commit)
    for where, command in (("the host's /opt/fbx/deploy/try", "sudo ls -A /opt/fbx/deploy/try"),
                           ("the front's /srv/try", "sudo docker exec fbx-front-1 ls -A /srv/try")):
        held = sorted(ssh(host, command).split())
        if held != files:
            fail(f"{where} holds {held}, not {commit[:12]}'s deploy/aws/try {files}")
    for name in files:
        path = "/try/" if name == "index.html" else f"/try/{name}"
        with urllib.request.urlopen(base + path, timeout=30, context=context) as answer:
            served, headers = answer.read(), answer.headers
        want = subprocess.run(["git", "-C", str(ROOT), "show", f"{commit}:deploy/aws/try/{name}"], capture_output=True, check=True).stdout
        if hashlib.sha256(served).digest() != hashlib.sha256(want).digest():
            fail(f"{path} on the host is not deploy/aws/try/{name} at {commit[:12]}")
        csp = headers.get("Content-Security-Policy", "")
        if any(part not in csp for part in PAGE_CSP) or any(headers.get(k) != v for k, v in PAGE_HEADERS.items()):
            fail(f"{path} lacks the page's headers: {dict(headers)}")
    line = ssh(host, "sudo docker exec fbx-exchange-1 fbx-exchange key create --account new --scope trade")
    key_id = json.loads(line)["id"]
    try:
        answers = [(target, *page_signed(base, line, method, target)) for method, target in (("POST", "/v1/faucet"), ("GET", "/v1/balance"))]
    finally:
        ssh(host, f"sudo docker exec fbx-exchange-1 fbx-exchange key revoke {key_id}")
    for target, status, answer in answers:
        if status != 200:
            fail(f"{target} signed by the page's sign.js answered {status}: {answer}")
    status, answer = page_signed(base, line, "GET", "/v1/balance")
    if status != 401:
        fail(f"the page check's revoked key answered {status}: {answer}")
    print(f"PASS: the host and the front hold exactly {commit[:12]}'s {len(files)} page files, /try/ and its {len(files) - 1} other files are {commit[:12]}'s with the page's headers, and the host takes a faucet claim and a balance read signed by the page's sign.js, and refuses the key once revoked")


def operator_cidr():
    text = (CONFIG / "try-host-operator-cidr").read_text().strip()
    net = ipaddress.ip_network(text, strict=True)
    if net.version != 4 or net.prefixlen != 32:
        fail(f"the operator's address {text} is not one IPv4 address")
    return str(net)


def access(host):
    found = aws("ec2", "describe-instances", "--filters", "Name=tag:Name,Values=fbx-try-host", "Name=instance-state-name,Values=running")
    instances = [i for r in found["Reservations"] for i in r["Instances"]]
    if len(instances) != 1:
        fail(f"{len(instances)} running try hosts")
    instance = instances[0]
    groups = instance["SecurityGroups"]
    if len(groups) != 1:
        fail(f"the try host has {len(groups)} security groups")
    group = aws("ec2", "describe-security-groups", "--group-ids", groups[0]["GroupId"])["SecurityGroups"][0]
    operator = operator_cidr()
    rules = set()
    for rule in group["IpPermissions"]:
        if rule.get("Ipv6Ranges") or rule.get("PrefixListIds") or rule.get("UserIdGroupPairs"):
            fail(f"an ingress rule beyond IPv4 ranges: {rule}")
        rules.add((rule.get("IpProtocol"), rule.get("FromPort"), rule.get("ToPort"), tuple(sorted(r["CidrIp"] for r in rule.get("IpRanges", [])))))
    expected = {("tcp", 80, 80, ("0.0.0.0/0",)), ("tcp", 443, 443, ("0.0.0.0/0",)), ("tcp", 22, 22, (operator,))}
    if rules != expected or len(group["IpPermissions"]) != 3:
        fail(f"ingress rules {sorted(rules)}, not {sorted(expected)}")
    metadata = instance["MetadataOptions"]
    if (metadata.get("HttpEndpoint"), metadata.get("HttpTokens"), metadata.get("HttpPutResponseHopLimit")) != ("enabled", "required", 1):
        fail(f"instance metadata {metadata}, not tokens required with a hop limit of 1")
    profile = instance["IamInstanceProfile"]["Arn"].rsplit("/", 1)[-1]
    roles = aws("iam", "get-instance-profile", "--instance-profile-name", profile)["InstanceProfile"]["Roles"]
    if len(roles) != 1:
        fail(f"the instance profile has {len(roles)} roles")
    role = roles[0]["RoleName"]
    attached = [p["PolicyArn"] for p in aws("iam", "list-attached-role-policies", "--role-name", role)["AttachedPolicies"]]
    inline = aws("iam", "list-role-policies", "--role-name", role)["PolicyNames"]
    if attached or inline != ["fbx-try-host-ecr"]:
        fail(f"the host's role holds {attached} and inline {inline}, not its one ECR policy")
    document = aws("iam", "get-role-policy", "--role-name", role, "--policy-name", "fbx-try-host-ecr")["PolicyDocument"]
    account = aws("sts", "get-caller-identity")["Account"]
    want_repos = sorted(f"arn:aws:ecr:{REGION}:{account}:repository/{r}" for r in REPOSITORIES)
    grants = sorted((tuple(sorted(st["Action"] if isinstance(st["Action"], list) else [st["Action"]])), tuple(sorted(st["Resource"] if isinstance(st["Resource"], list) else [st["Resource"]])), st["Effect"]) for st in document["Statement"])
    expected = sorted([
        (("ecr:GetAuthorizationToken",), ("*",), "Allow"),
        (("ecr:BatchCheckLayerAvailability", "ecr:BatchGetImage", "ecr:GetDownloadUrlForLayer"), tuple(want_repos), "Allow"),
    ])
    if grants != expected:
        fail(f"the host's ECR policy grants {grants}, not pulls from its five repositories")
    settings = dict(l.split(" ", 1) for l in ssh(host, "sudo sshd -T").splitlines() if " " in l)
    wanted = {"passwordauthentication": "no", "kbdinteractiveauthentication": "no", "permitrootlogin": "no", "pubkeyauthentication": "yes"}
    if any(settings.get(k) != v for k, v in wanted.items()):
        fail(f"sshd settings {[(k, settings.get(k)) for k in wanted]}")
    fbx_user = ssh(host, "echo $(id -u fbx):$(id -g fbx)").strip()
    if fbx_user.startswith("0:") or fbx_user.endswith(":0") or ":" not in fbx_user:
        fail(f"the fbx user is {fbx_user}")
    for name in ("net", "front", "exchange"):
        c = json.loads(ssh(host, f"sudo docker inspect fbx-{name}-1"))[0]
        h = c["HostConfig"]
        if h["Privileged"] or h.get("CapAdd") or h.get("CapDrop") != ["ALL"] or not h["ReadonlyRootfs"] or "no-new-privileges:true" not in (h.get("SecurityOpt") or []):
            fail(f"{name} runs with privileges, capabilities, a writable root or without no-new-privileges")
        if name in ("net", "front") and c["Config"]["User"] != "65532:65532":
            fail(f"{name} runs as {c['Config']['User']!r}")
        if name == "exchange" and c["Config"]["User"] != fbx_user:
            fail(f"the exchange runs as {c['Config']['User']!r}, not the fbx user {fbx_user}")
        if name == "net":
            ports = {k: [b["HostPort"] for b in v] for k, v in (h.get("PortBindings") or {}).items()}
            if c["Config"]["Entrypoint"] != ["sleep", "infinity"] or ports != {"8000/tcp": ["80"], "8443/tcp": ["443"]}:
                fail(f"the holder runs {c['Config']['Entrypoint']} and publishes {ports}")
    print(f"PASS: exactly three ingress rules (80 and 443 to all, 22 from {operator} alone, nothing IPv6); IMDSv2 with a hop limit of 1 and a role that may only pull from its four ECR repositories; sshd takes keys only and no root; the holder, front and exchange run without privileges or capabilities, read-only, with no-new-privileges")


def state_versions(bucket):
    texts = []
    listed = aws("s3api", "list-object-versions", "--bucket", bucket, "--prefix", "fbx-exchange/")
    with tempfile.TemporaryDirectory() as d:
        for v in listed.get("Versions", []):
            out = pathlib.Path(d) / "state"
            run(["aws", "--region", REGION, "s3api", "get-object", "--bucket", bucket, "--key", v["Key"], "--version-id", v["VersionId"], str(out)])
            texts.append(out.read_text(errors="replace"))
            out.unlink()
    return texts


def no_secret_leaked(host):
    bucket = (CONFIG / "try-host-state-bucket").read_text().strip()
    backend = json.loads((ROOT / "deploy/aws/terraform/.terraform/terraform.tfstate").read_text())["backend"]["config"]["bucket"]
    if backend != bucket:
        fail(f"Terraform's backend is {backend}, not {bucket}")
    versions = state_versions(bucket)
    if not versions:
        fail("the state bucket holds no state")
    history = run(["git", "-C", str(ROOT), "log", "-p", "--all", "--full-history"])
    staged = run(["git", "-C", str(ROOT), "diff", "--cached"])
    tracked = run(["git", "-C", str(ROOT), "ls-files", "-z"]).split("\0")
    tree = "".join((ROOT / p).read_text(errors="replace") for p in tracked if p and (ROOT / p).is_file())
    logs = sorted(CONFIG.glob("try-host-ansible-*.log"))
    if not logs:
        fail(f"no playbook log in {CONFIG}: run the playbook through deploy/aws/play.sh")
    shared = [l.name for l in logs if l.stat().st_mode & 0o077]
    if shared:
        fail(f"playbook logs others can read: {shared}")
    text = "".join(versions) + history + staged + tree + "".join(l.read_text(errors="replace") for l in logs)
    scan = "sudo python3 -I -c 'import pathlib,sys; t=sys.stdin.read(); v={x.split(\"=\",1)[-1].strip() for f in pathlib.Path(\"/opt/fbx/state/secrets\").iterdir() if f.is_file() for x in f.read_text().splitlines()}; v={x for x in v if len(x)>=16}; print(len(v), sum(x in t for x in v))'"
    count, hits = ssh(host, scan, text.encode()).split()
    if int(count) < 6 or hits != "0":
        fail(f"{hits} of {count} secret values appear in the state, the repository or the playbook log")
    block = aws("s3api", "get-public-access-block", "--bucket", bucket)["PublicAccessBlockConfiguration"]
    if not all(block.values()) or len(block) != 4:
        fail(f"the state bucket's public access block is {block}")
    rules = aws("s3api", "get-bucket-encryption", "--bucket", bucket)["ServerSideEncryptionConfiguration"]["Rules"]
    if [(r["ApplyServerSideEncryptionByDefault"]["SSEAlgorithm"], r.get("BucketKeyEnabled")) for r in rules] != [("AES256", True)]:
        fail(f"the state bucket's encryption is {rules}, not the AES256 with a bucket key that state-bucket.sh sets")
    if aws("s3api", "get-bucket-versioning", "--bucket", bucket).get("Status") != "Enabled":
        fail("the state bucket does not keep versions")
    print(f"PASS: none of the host's {count} secret values is in any of the {len(versions)} Terraform state versions, the repository's history, index or tree, or the {len(logs)} playbook logs; the state bucket is Terraform's backend, keeps versions, blocks public access and is encrypted")


def main(argv):
    if len(argv) != 3:
        sys.exit("usage: try_host.py <host> <commit>")
    for tool in TOOLS:
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    host, commit = argv[1], argv[2]
    missing = ssh(host, "for t in " + " ".join(HOST_TOOLS) + "; do PATH=$PATH:/usr/sbin command -v $t >/dev/null || echo $t; done").split()
    if missing:
        fail(f"the host lacks {missing}")
    serving(host)
    survives_a_restart(host)
    provenance(host, commit)
    images(host, commit)
    environment(host)
    clock(host)
    seals(host)
    trading(host)
    key_page(host, commit)
    access(host)
    no_secret_leaked(host)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
