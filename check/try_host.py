import calendar
import json
import os
import pathlib
import shutil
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
SERVICES = {"exchange": "fbx-exchange", "front": "fbx-front", "minio": "fbx-minio"}
CONFIG = pathlib.Path(os.environ.get("FBX_TRY_CONFIG", pathlib.Path.home() / ".config/fbx"))
TOOLS = ["ssh", "aws", "terraform", "curl", "git"]


def fail(what):
    print(f"FAIL: {what}", file=sys.stderr)
    sys.exit(1)


def run(args, stdin=None):
    out = subprocess.run(args, input=stdin, capture_output=True, check=False)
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


def survives_a_restart(host):
    ssh(host, "sudo docker restart fbx-exchange-1")
    deadline = time.monotonic() + 90
    while True:
        try:
            status, _ = fbx_request.call(f"https://{host}", "GET", "/v1/markets")
        except OSError:
            status = None
        if status == 200:
            break
        if time.monotonic() > deadline:
            fail(f"after the exchange restarted, /v1/markets answered {status} for 90 s")
        time.sleep(3)
    owner = ssh(host, "sudo docker inspect --format '{{.HostConfig.NetworkMode}}' fbx-exchange-1 fbx-front-1").split()
    holder = ssh(host, "sudo docker inspect --format '{{.Id}}' fbx-net-1").strip()
    if owner != [f"container:{holder}"] * 2:
        fail(f"the exchange and the front do not share the holder's network namespace: {owner}")
    print("PASS: after the exchange restarts, the front serves again through the namespace both share with the holder")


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
    wanted = ["FBX_ENVIRONMENT=certification", f"FBX_SEAL_INTERVAL_MS={INTERVAL_US // 1000}"]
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
    running = ssh(host, "sudo docker ps --format '{{.Names}}'").split()
    if "fbx-chrony-1" in running:
        fail("the chrony container runs on the try host, where the server reads the host's chrony")
    for where, error in (("the host", host_error), ("the chrony the exchange reads", exchange_error)):
        if error > MAX_ERROR_NS:
            fail(f"{where}'s chrony error is {error} ns, over 1 ms")
    print(f"PASS: the host's chrony takes {ENDPOINT} alone, synchronised with leap status Normal, and the exchange reads it (no chrony container); errors {host_error} ns and {exchange_error} ns as read, under 1 ms")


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


def trading(host):
    base = f"https://{host}"
    start = head(host)
    with tempfile.TemporaryDirectory() as d:
        keys = pathlib.Path(d)
        os.chmod(keys, 0o700)
        (buyer, buyer_account, buyer_id), (seller, seller_account, seller_id) = make_key(host, keys), make_key(host, keys)
        for key in (buyer, seller):
            status, answer = fbx_request.signed(base, key, "POST", "/v1/faucet")
            if status != 200:
                fail(f"the faucet answered {status}: {answer}")
        price = coinbase_ticks()
        for key, side in ((buyer, "buy"), (seller, "sell")):
            order = json.dumps({"client_id": 1, "lots": 1, "price": price, "side": side, "tif": "gtc"}).encode()
            status, answer = fbx_request.signed(base, key, "POST", "/v1/orders", order)
            if status != 200:
                fail(f"a {side} at {price} answered {status}: {answer}")
        deadline = time.monotonic() + 2 * INTERVAL_US / 1e6 + 30
        while True:
            fills = [r for r in records_after(host, start) if r["kind"] == "fill"]
            if {f["account"] for f in fills} >= {buyer_account, seller_account}:
                break
            if time.monotonic() > deadline:
                fail(f"no fill for both accounts within two intervals: {fills}")
            time.sleep(5)
        prices = {f["body"]["price"] for f in fills if f["account"] in (buyer_account, seller_account)}
        if len(prices) != 1:
            fail(f"the two sides filled at {prices}")
        fees = sum(f["body"]["fee"] for f in fills if f["account"] in (buyer_account, seller_account))
        if fees != 2 * TAKER_FEE_MICROS:
            fail(f"the fills paid {fees} micro-USDT in fees, not two aggressive fees of {TAKER_FEE_MICROS}")
        held = [balances(base, k) for k in (buyer, seller)]
        btc = sum(int(b["btc_available"]) + int(b["btc_reserved"]) for b in held)
        usdt = sum(int(b["usdt_available"]) + int(b["usdt_reserved"]) for b in held)
        if btc != 2 * FAUCET_SATS or usdt + fees != 2 * FAUCET_MICROS:
            fail(f"balances do not add up: BTC {btc} sats, USDT {usdt} + fees {fees} micros")
        for key, key_id in ((buyer, buyer_id), (seller, seller_id)):
            ssh(host, f"sudo docker exec fbx-exchange-1 fbx-exchange key revoke {key_id}")
            status, answer = fbx_request.signed(base, key, "GET", "/v1/balance")
            if status != 401:
                fail(f"a revoked key answered {status}: {answer}")
    print(f"PASS: two new accounts' keys claim the faucet, a buy and a sell cross and fill at {prices.pop()} ticks, the balances and {fees} micro-USDT of fees add up to the two faucet credits, and both revoked keys are refused")


def access(host):
    found = aws("ec2", "describe-instances", "--filters", "Name=tag:Name,Values=fbx-try-host", "Name=instance-state-name,Values=running")
    instances = [i for r in found["Reservations"] for i in r["Instances"]]
    if len(instances) != 1:
        fail(f"{len(instances)} running try hosts")
    groups = instances[0]["SecurityGroups"]
    if len(groups) != 1:
        fail(f"the try host has {len(groups)} security groups")
    group = aws("ec2", "describe-security-groups", "--group-ids", groups[0]["GroupId"])["SecurityGroups"][0]
    operator = (CONFIG / "try-host-operator-cidr").read_text().strip()
    for rule in group["IpPermissions"]:
        if rule.get("Ipv6Ranges") or rule.get("PrefixListIds") or rule.get("UserIdGroupPairs"):
            fail(f"an ingress rule beyond IPv4 ranges: {rule}")
        cidrs = sorted(r["CidrIp"] for r in rule.get("IpRanges", []))
        ports = (rule.get("IpProtocol"), rule.get("FromPort"), rule.get("ToPort"))
        allowed = {("tcp", 80, 80): ["0.0.0.0/0"], ("tcp", 443, 443): ["0.0.0.0/0"], ("tcp", 22, 22): [operator]}
        if allowed.get(ports) != cidrs:
            fail(f"ingress {ports} from {cidrs}")
    settings = dict(l.split(" ", 1) for l in ssh(host, "sudo sshd -T").splitlines() if " " in l)
    if settings.get("passwordauthentication") != "no" or settings.get("permitrootlogin") != "no":
        fail("sshd allows passwords or root")
    print(f"PASS: one security group: 80 and 443 open, 22 from {operator} alone, no IPv6 rule; sshd takes keys only and no root")


def no_secret_leaked(host):
    state = run(["terraform", f"-chdir={ROOT / 'deploy/aws/terraform'}", "show", "-json"])
    tracked = run(["git", "-C", str(ROOT), "ls-files", "-z"]).split("\0")
    text = state + "".join((ROOT / p).read_text(errors="replace") for p in tracked if p and (ROOT / p).is_file())
    log = CONFIG / "try-host-ansible.log"
    if not log.exists():
        fail(f"{log} is missing: run the playbook through deploy/aws/play.sh")
    text += log.read_text(errors="replace")
    scan = "sudo python3 -I -c 'import pathlib,sys; t=sys.stdin.read(); v={x.split(\"=\",1)[-1].strip() for f in pathlib.Path(\"/opt/fbx/state/secrets\").iterdir() if f.is_file() for x in f.read_text().splitlines()}; v={x for x in v if len(x)>=16}; print(len(v), sum(x in t for x in v))'"
    count, hits = ssh(host, scan, text.encode()).split()
    if int(count) < 6 or hits != "0":
        fail(f"{hits} of {count} secret values appear in the state, the repository or the playbook log")
    bucket = (CONFIG / "try-host-state-bucket").read_text().strip()
    block = aws("s3api", "get-public-access-block", "--bucket", bucket)["PublicAccessBlockConfiguration"]
    if not all(block.values()) or len(block) != 4:
        fail(f"the state bucket's public access block is {block}")
    aws("s3api", "get-bucket-encryption", "--bucket", bucket)
    print(f"PASS: none of the host's {count} secret values is in the Terraform state, the repository or the playbook log; the state bucket blocks public access and is encrypted")


def main(argv):
    if len(argv) != 3:
        sys.exit("usage: try_host.py <host> <commit>")
    for tool in TOOLS:
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    host, commit = argv[1], argv[2]
    serving(host)
    survives_a_restart(host)
    images(host, commit)
    environment(host)
    clock(host)
    seals(host)
    trading(host)
    access(host)
    no_secret_leaked(host)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
