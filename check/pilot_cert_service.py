import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_cert_play as host_play
import pilot_custody_tls as tls
import pilot_secret_paths as secret_paths

ROOT = Path(__file__).resolve().parent.parent
CERT = ROOT / "deploy" / "pilot-cert"
CUSTODY_PLAY = "/repo/deploy/pilot-cert/ansible/custody.yml"
REGISTRY = "688090942172.dkr.ecr.us-east-1.amazonaws.com/fbx-custody"
RAIL = "BTC/bitcoin-regtest"
WALLET = "fbx-pilot-testnet4"
INTERNAL_IP = "172.31.33.120"
PARAMETER = "/fbx-pilot/cert/testnet4-wallet-passphrase"
USER = "fbx-custody"
NODE_USER = "bitcoin-testnet4"
MOUNT = "/srv/bitcoin-testnet4"
RUN_DIR = "/run/fbx-custody"
PASSPHRASE = f"{RUN_DIR}/passphrase"
COOKIE = "/run/bitcoin-testnet4/rpc.cookie"
TLS_DIR = "/etc/fbx-custody/tls"
LOG = "/var/log/fbx-custody/service.log"
AWS_ZIP = "awscli-exe-linux-x86_64-2.40.0.zip"
AWS_ZIP_URL = f"https://awscli.amazonaws.com/{AWS_ZIP}"
WALLET_SH = "/usr/local/lib/fbx/testnet4-wallet.sh"
STAGES = f"{MOUNT}/fbx-wallet-stages.jsonl"
EVIDENCE = f"{MOUNT}/fbx-wallet-evidence.json"
BACKUP = f"{MOUNT}/backup/descriptors.age"
BACKUP_NEW = f"{BACKUP}.new"
OTHER_AGE_KEY = "/root/fbx-test-age-other.key"
MEM = "/var/lib/fbx-test/mem"
KEYS = "/var/lib/fbx-test/keys"
SECRETS = f"{KEYS}/secrets.json"
DISK_RUNTIME = "/var/lib/fbx-test/disk-runtime"
SPY = "/var/lib/fbx-test/spy"
SYNC_SPY = "/var/lib/fbx-test/sync-spy"
SYNC_LOG = "/var/lib/fbx-test/sync.log"
SWAPPABLE = "/var/lib/fbx-test/swappable"
CORE_LOG = "/var/lib/fbx-test/core-limits"
SWAP_FLAG = "/var/lib/fbx-test/swap-backup"
BACKUP_ORIG = "/var/lib/fbx-test/backup.orig"
MARKER = "/var/lib/fbx-test/restore-marker"
DURING = "/var/lib/fbx-test/scan-during"
RESTORED = "/var/lib/fbx-test/restore.json"
AGENT = "cwagent"
WALLET_LOG = "/var/lib/fbx-test/wallet.log"
AGE_KEY = "/root/fbx-test-age.key"
ALL_STAGES = ["intent", "created", "labelled", "recorded", "backed_up"]
HEALTH = "/var/log/fbx-custody/health.jsonl"
UNLOCK = "/var/log/fbx-custody/unlock.jsonl"
CW_CUSTODY = "/opt/aws/amazon-cloudwatch-agent/etc/fbx-custody.json"
SERVICE_GROUP = "fbx-pilot-cert-custody-service"
EXPLORER_PORT = 18480
EXPLORER_URL = f"http://127.0.0.1:{EXPLORER_PORT}/testnet4/api/blocks/tip/height"
PEER_PORTS = [18444 + 2 * i for i in range(1, 5)]
EXPLORER = r"""
import http.server

class Tip(http.server.BaseHTTPRequestHandler):
    timeout = 5

    def do_GET(self):
        body = open("/etc/fbx-test/explorer-height", "rb").read()
        self.send_response(200 if self.path == "/testnet4/api/blocks/tip/height" else 404)
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass

http.server.ThreadingHTTPServer(("127.0.0.1", 18480), Tip).serve_forever()
"""
NODE_FREE_BYTES = 256 * 1024 * 1024
LEASE_BOUND_S = 90
RESTART_S = 30
BOUND_S = 120
REGTEST_CONF = f"""chain=regtest
server=1
listen=0
disablewallet=0
blockfilterindex=1
fallbackfee=0.0001
rpccookieperms=group
rpccookiefile={COOKIE}
[regtest]
rpcbind=127.0.0.1
rpcallowip=127.0.0.1
rpcport=48332
"""
FAKE_AWS = f"""#!/bin/sh
echo "aws $*" >> /var/lib/fbx-test/aws.calls
case "$*" in
  'ec2 describe-volumes '*) cat /etc/fbx-test/attached ;;
  'ssm get-parameter --region us-east-1 --name {PARAMETER} --with-decryption --query Parameter.Value --output text') cat /etc/fbx-test/ssm-answer ;;
  'ecr get-login-password --region us-east-1') echo fbx-test-ecr-token ;;
  *) echo "the test's aws does not answer $*" >&2; exit 2 ;;
esac
"""
FORWARD = r"""
import socket
import sys
import threading

listen, target = sys.argv[1], (sys.argv[2], int(sys.argv[3]))


def pipe(a, b):
    try:
        while True:
            data = a.recv(65536)
            if not data:
                break
            b.sendall(data)
    except OSError:
        pass
    finally:
        for s in (a, b):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


server = socket.create_server((listen, 9443))
while True:
    client, _ = server.accept()
    upstream = socket.create_connection(target, timeout=10)
    upstream.settimeout(None)
    threading.Thread(target=pipe, args=(client, upstream), daemon=True).start()
    threading.Thread(target=pipe, args=(upstream, client), daemon=True).start()
"""
KEY_SECRETS = r"""
import json, re, sys
ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
texts = sorted(set(re.findall("tprv[1-9A-HJ-NP-Za-km-z]{100,112}", sys.stdin.read())))
raw = []
for t in texts:
    n = 0
    for c in t:
        n = n * 58 + ALPHABET.index(c)
    b = n.to_bytes(82, "big")
    raw.append(b[46:78].hex())
json.dump({"text": texts, "raw": raw}, sys.stdout)
"""
KEY_SCAN = r"""
import json, os, sys
marker, secrets_path, out = sys.argv[1:4]
since = os.stat(marker).st_mtime
want = json.load(open(secrets_path))
needles = [t.encode() for t in want["text"]] + [bytes.fromhex(h) for h in want["raw"]]
MEMORY = {"tmpfs", "ramfs", "proc", "sysfs", "devtmpfs", "devpts", "mqueue", "cgroup", "cgroup2", "securityfs", "debugfs", "tracefs",
          "fusectl", "configfs", "pstore", "bpf", "hugetlbfs", "autofs", "binfmt_misc", "nsfs", "efivarfs"}
mounts = {}
for line in open("/proc/self/mountinfo"):
    left, right = line.split(" - ", 1)
    mounts[left.split()[4].replace("\040", " ")] = right.split()[0]
disk = sorted(m for m, kind in mounts.items() if kind not in MEMORY)
found, scanned = [], 0
for top in disk:
    for here, dirs, files in os.walk(top):
        dirs[:] = [d for d in dirs if os.path.join(here, d) not in mounts]
        for name in files:
            path = os.path.join(here, name)
            try:
                st = os.lstat(path)
                if not os.path.isfile(path) or os.path.islink(path) or max(st.st_mtime, st.st_ctime) < since:
                    continue
                data = open(path, "rb").read()
            except OSError:
                continue
            scanned += 1
            if any(n in data for n in needles):
                found.append(path)
with open(out, "a") as f:
    f.write(json.dumps({"disk": disk, "scanned": scanned, "found": sorted(set(found)), "needles": len(needles)}) + "\n")
"""
results = []
notes = {}


def fail(message):
    for number, name, problems in results:
        print(f"FAIL {number} {name}: {'; '.join(problems)}" if problems else f"PASS {number} {name}")
    print(f"FAIL: {message}", flush=True)
    sys.exit(1)


def check(number, name, problems):
    results.append((number, name, problems))


def operator_key(work, n):
    key = work / f"operator-{n}.key"
    subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(key)], check=True, capture_output=True)
    der = subprocess.run(["openssl", "pkey", "-in", str(key), "-pubout", "-outform", "DER"], check=True, capture_output=True).stdout
    return der[-32:].hex()


def launch_terms(work):
    path = work / "terms.json"
    path.write_text(json.dumps({"operators": sorted(operator_key(work, n) for n in range(2)),
                                "rails": [{"minimum": "10000", "rail": RAIL, "token": None}]}))
    os.chmod(path, 0o600)
    return path


class Box:
    def __init__(self, host):
        self.host = host

    def sh(self, script, check=True, timeout=600, stdin=None):
        return self.host.sh(script, check=check, timeout=timeout, stdin=stdin)

    def put(self, path, text, mode="0600", owner="root"):
        self.sh(f"install -D -m {mode} -o {owner} -g {owner} /dev/stdin {path}", stdin=text)

    def cli(self, *args, wallet=None, stdin=None, check=True):
        target = f" -rpcwallet={wallet}" if wallet else ""
        return self.sh(f"runuser -u {NODE_USER} -- /usr/local/bin/bitcoin-cli -datadir={MOUNT}{target} {' '.join(args)}", check=check,
                       stdin=stdin, timeout=300)

    def active(self):
        return self.sh("systemctl is-active fbx-custody", check=False).stdout.strip()

    def log_size(self):
        r = self.sh(f"stat -c %s {LOG}", check=False)
        return int(r.stdout.strip()) if r.returncode == 0 else 0

    def lease_after(self, offset, bound=LEASE_BOUND_S):
        deadline = time.monotonic() + bound
        while time.monotonic() < deadline:
            r = self.sh(f"tail -c +{offset + 1} {LOG} 2>/dev/null | grep -c '^lease held$' || true", check=False)
            if r.stdout.strip() not in ("", "0"):
                return True
            time.sleep(1)
        return False

    def exists(self, path):
        return self.sh(f"test -e {path}", check=False).returncode == 0

    def unlocked_until(self):
        r = self.cli("getwalletinfo", wallet=WALLET, check=False)
        return json.loads(r.stdout).get("unlocked_until") if r.returncode == 0 else None

    def tail(self):
        said = self.sh(f"tail -n 12 {LOG} 2>&1", check=False).stdout[-1500:]
        return said + self.sh("journalctl -u fbx-custody --no-pager -o cat -n 8 2>&1", check=False).stdout[-800:]


def gateway(network):
    r = host_play.docker("network", "inspect", network, "--format", "{{(index .IPAM.Config 0).Gateway}}")
    ip = r.stdout.strip()
    if not re.fullmatch(r"\d+\.\d+\.\d+\.\d+", ip):
        fail(f"the test network {network} has no gateway address: {ip!r}")
    return ip


def node(box):
    v = host_play.volume(9)
    box.host.disk("service-node", [f"disk/by-id/nvme-Amazon_Elastic_Block_Store_{host_play.serial(v)}"], serial_short=host_play.serial(v), size="1G")
    rc, out = box.host.play(v, [host_play.INSTANCE])
    if rc != 0:
        fail(f"the node play exited {rc}: {out[-1500:]}")
    box.put(f"{MOUNT}/bitcoin.conf", REGTEST_CONF, mode="0400", owner=NODE_USER)
    free = int(box.sh(f"df -B1 --output=avail {MOUNT} | tail -n 1").stdout)
    if free < NODE_FREE_BYTES:
        fail(f"{MOUNT} has {free} bytes free, under the {NODE_FREE_BYTES} a regtest start needs (Core's 50 MiB floor and a 16 MiB block file, spike 21)")
    started = time.monotonic()
    box.sh("systemctl restart bitcoind-testnet4")
    restarted = time.monotonic() - started
    up = box.cli("-rpcwait", "-rpcwaittimeout=120", "getblockchaininfo", check=False)
    if up.returncode != 0 or json.loads(up.stdout).get("chain") != "regtest":
        said = box.sh(f"systemctl status bitcoind-testnet4 --no-pager -n 0 2>&1; journalctl -u bitcoind-testnet4 --no-pager -o short-monotonic -n 30 2>&1; "
                      f"tail -n 60 {MOUNT}/regtest/debug.log 2>&1; tail -n 15 {MOUNT}/testnet4/debug.log 2>&1; cat /proc/pressure/io", check=False).stdout
        fail(f"the regtest node in place of testnet4 did not answer within 120 s of a restart that took {restarted:.1f} s: "
             f"{(up.stdout + up.stderr)[-300:]}\n{said[-6000:]}\nbuild machine /proc/pressure/io: {Path('/proc/pressure/io').read_text()}")


def operators_wallet(box, passphrase):
    box.cli("-named", "-stdin", "createwallet", f"wallet_name={WALLET}", "descriptors=true", "load_on_startup=true",
            stdin=f"passphrase={passphrase}\n")
    if not box.cli("getnewaddress", "house", "bech32", wallet=WALLET).stdout.strip():
        fail("the operator's wallet gave no house address")
    if box.unlocked_until() != 0:
        fail("the operator's wallet is not encrypted and locked")


def wallet_run(box, *args, env=""):
    r = box.sh(f"{env}{WALLET_SH} {' '.join(args)} 2>&1 | tee -a {WALLET_LOG}", check=False, timeout=900)
    return r.returncode, r.stdout


def create_run(box, recipient, env=""):
    return wallet_run(box, "create", "/usr/local/bin/aws", "us-east-1", PARAMETER, recipient, env=env)


def sync_order(box, recipient):
    box.sh(f"install -d -m 0755 {SYNC_SPY} && rm -f {SYNC_LOG} && rm -rf {MOUNT}/backup && cat > {SYNC_SPY}/sync && chmod 755 {SYNC_SPY}/sync", stdin=f"""#!/bin/sh
echo "sync $* lines=$(cat {STAGES} 2>/dev/null | wc -l)" >> {SYNC_LOG}
exec /usr/bin/sync "$@"
""")
    rc, out = create_run(box, recipient, env=f"PATH={SYNC_SPY}:$PATH ")
    log = box.sh(f"cat {SYNC_LOG}", check=False).stdout.splitlines()
    problems = []
    if rc != 0:
        problems.append(f"the fresh run with the sync shim exited {rc}: {out[-600:]}")
    want = [f"sync {MOUNT} lines=4", f"sync {BACKUP_NEW} lines=4", f"sync {MOUNT}/backup lines=4", f"sync {STAGES} lines=5", f"sync {MOUNT}/backup lines=5"]
    at = [log.index(w) if w in log else -1 for w in want]
    if -1 in at or at != sorted(at):
        problems.append(f"the syncs ran as {log}, not the backup's folder made durable (its parent synced), descriptors.age.new synced, then its folder, "
                        f"before the backed_up line, and the folder again after the rename ({want} in that order)")
    return problems


def sha(box, path):
    return box.sh(f"sha256sum {path} 2>/dev/null | cut -d' ' -f1", check=False).stdout.strip()


def journaled_backup(box):
    for line in stage_lines(box).splitlines():
        try:
            v = json.loads(line)
        except ValueError:
            continue
        if v.get("stage") == "backed_up":
            return v.get("sha256")
    return None


def stage_lines(box):
    r = box.sh(f"cat {STAGES}", check=False)
    return r.stdout if r.returncode == 0 else ""


def stage_names(box):
    names = []
    for line in stage_lines(box).splitlines():
        try:
            names.append(json.loads(line)["stage"])
        except (ValueError, KeyError, TypeError):
            names.append(f"unreadable {line[:80]!r}")
    return names


def drop_wallet(box):
    box.cli("unloadwallet", WALLET, check=False)
    box.sh(f"rm -rf {MOUNT}/regtest/wallets/{WALLET} {STAGES} {EVIDENCE} {BACKUP}")


def write_intent(box, at):
    height = box.cli("getblockcount").stdout.strip()
    box.put(STAGES, json.dumps({"stage": "intent", "time": at, "height": int(height)}) + "\n")


def next_second(box):
    now = int(box.sh("date +%s").stdout)
    box.sh(f"until [ \"$(date +%s)\" -gt {now} ]; do sleep 0.1; done")
    return now


def make_wallet(box, passphrase=None):
    if passphrase is None:
        box.cli("-named", "createwallet", f"wallet_name={WALLET}", "descriptors=true", "load_on_startup=true")
    else:
        box.cli("-named", "-stdin", "createwallet", f"wallet_name={WALLET}", "descriptors=true", "load_on_startup=true",
                stdin=f"passphrase={passphrase}\n")


def wallet_info(box):
    r = box.cli("getwalletinfo", wallet=WALLET, check=False)
    return json.loads(r.stdout) if r.returncode == 0 else {}


def house_addresses(box):
    r = box.cli("getaddressesbylabel", "house", wallet=WALLET, check=False)
    return sorted(json.loads(r.stdout)) if r.returncode == 0 else []


def age_identity(box, key=AGE_KEY):
    made = box.sh(f"rm -f {key} && age-keygen -o {key} 2>/dev/null && age-keygen -y {key}", check=False)
    recipient = made.stdout.strip()
    return recipient if made.returncode == 0 and recipient.startswith("age1") else None


def s5_6(box, recipient, right):
    problems = []
    if recipient is None:
        check("S5.6", "wallet_stages_resume_and_stop_as_stated", ["age-keygen is not on the host, so no backup recipient (the node play installs age)"])
        return
    drop_wallet(box)
    problems += sync_order(box, recipient)
    drop_wallet(box)
    rc, out = create_run(box, recipient)
    if rc != 0 or stage_names(box) != ALL_STAGES or wallet_info(box).get("unlocked_until") != 0:
        problems.append(f"a fresh run exited {rc} with the stages {stage_names(box)} and the wallet {wallet_info(box)}: {out[-600:]}")

    def unencrypted():
        write_intent(box, next_second(box))
        make_wallet(box)

    def with_a_transaction():
        write_intent(box, next_second(box))
        make_wallet(box, right)
        address = box.cli("getnewaddress", wallet=WALLET).stdout.strip()
        box.cli("generatetoaddress", "1", address)

    def born_before():
        make_wallet(box, right)
        write_intent(box, int(wallet_info(box).get("birthtime", 0)) + 5)

    def fresh_encrypted():
        write_intent(box, next_second(box))
        make_wallet(box, right)

    for label, make, adopted in (("an unencrypted wallet", unencrypted, False), ("a wallet with a transaction", with_a_transaction, False),
                                 ("a wallet born before the intent", born_before, False), ("a fresh encrypted empty wallet", fresh_encrypted, True)):
        drop_wallet(box)
        make()
        before = stage_lines(box)
        rc, out = create_run(box, recipient)
        if adopted:
            if rc != 0 or stage_names(box) != ALL_STAGES or "adopted the wallet" not in out or not stage_lines(box).startswith(before):
                problems.append(f"intent without created, {label}: exited {rc}, stages {stage_names(box)}, not adopted and completed: {out[-600:]}")
        elif rc == 0 or "stopped for the operator" not in out or stage_lines(box) != before:
            problems.append(f"intent without created, {label}: exited {rc} with the stages {stage_names(box)}, not a stop that leaves the intent alone: {out[-600:]}")
    full = stage_lines(box)
    evidence = box.sh(f"cat {EVIDENCE}", check=False).stdout
    house = house_addresses(box)
    other = age_identity(box, OTHER_AGE_KEY)

    def resumed(label, kept):
        rc, out = create_run(box, recipient)
        got = stage_lines(box)
        if rc != 0 or stage_names(box) != ALL_STAGES or not got.startswith(kept):
            problems.append(f"{label}: the rerun exited {rc} with the stages {stage_names(box)}: {out[-600:]}")
        lines = got.splitlines()
        if house_addresses(box) != house or len(lines) < 3 or json.loads(lines[2]).get("house") != house[0]:
            problems.append(f"{label}: the house addresses are {house_addresses(box)}, not {house}")
        if box.sh(f"cat {EVIDENCE}", check=False).stdout != evidence:
            problems.append(f"{label}: the evidence changed")
        if wallet_info(box).get("unlocked_until") != 0:
            problems.append(f"{label}: the wallet is not locked after the rerun")
        if box.exists(BACKUP_NEW) or not sha(box, BACKUP) or sha(box, BACKUP) != journaled_backup(box):
            problems.append(f"{label}: the backup's SHA-256 {sha(box, BACKUP)!r} is not the journaled {journaled_backup(box)!r}, "
                            f"or {BACKUP_NEW} is left: {out[-400:]}")

    def stops(label, why):
        before, held, pending = stage_lines(box), sha(box, BACKUP), sha(box, BACKUP_NEW)
        rc, out = create_run(box, why)
        if rc == 0 or "stopped for the operator" not in out:
            problems.append(f"{label}: the rerun exited {rc}, not a stop for the operator: {out[-600:]}")
        if stage_lines(box) != before or sha(box, BACKUP) != held or sha(box, BACKUP_NEW) != pending:
            problems.append(f"{label}: the stop changed the stages or the backup files")

    if len(full.splitlines()) != 5 or len(house) != 1 or other is None:
        problems.append(f"the adopted wallet has {len(full.splitlines())} stage lines and the house addresses {house}, so no resume was tested")
    else:
        lines = full.splitlines(keepends=True)
        for n in range(1, 4):
            box.put(STAGES, "".join(lines[:n]))
            box.sh(f"rm -f {BACKUP}")
            resumed(f"killed after {ALL_STAGES[n - 1]}", "".join(lines[:n]))
            lines = stage_lines(box).splitlines(keepends=True)
        box.put(STAGES, "".join(lines[:4]))
        box.sh(f"mv {BACKUP} {BACKUP_NEW}")
        resumed("killed before the backup's journal line (the new ciphertext at descriptors.age.new)", "".join(lines[:4]))
        full = stage_lines(box)
        lines = full.splitlines(keepends=True)
        backup = sha(box, BACKUP)
        rc, out = create_run(box, recipient)
        if rc != 0 or stage_lines(box) != full or sha(box, BACKUP) != backup:
            problems.append(f"a rerun after every stage exited {rc} or changed the stages or the backup: {out[-600:]}")
        box.sh(f"mv {BACKUP} {BACKUP_NEW}")
        stops("killed after the backup's journal line, rerun with another recipient", other)
        resumed("killed after the backup's journal line, before its rename", full)
        if sha(box, BACKUP) != backup:
            problems.append("killed after the backup's journal line: the rerun made a new backup, not the journaled one renamed")
        stops("a rerun with another recipient", other)
        box.put(STAGES, "".join(lines[:4]))
        stops("a backup the journal does not hold", recipient)
        box.put(STAGES, full)
        box.sh(f"mv {BACKUP} /var/lib/fbx-test/backup.kept")
        stops("the backup deleted", recipient)
        box.sh(f"mv /var/lib/fbx-test/backup.kept {BACKUP}")
        box.sh(f"cp -p {BACKUP} /var/lib/fbx-test/backup.kept && printf x >> {BACKUP}")
        stops("the backup changed", recipient)
        box.sh(f"cp -p /var/lib/fbx-test/backup.kept {BACKUP} && rm -f /var/lib/fbx-test/backup.kept")
        box.sh(f"cp -p {EVIDENCE} /var/lib/fbx-test/evidence.kept && printf ' ' >> {EVIDENCE}")
        stops("the evidence changed", recipient)
        box.sh(f"cp -p /var/lib/fbx-test/evidence.kept {EVIDENCE} && rm -f /var/lib/fbx-test/evidence.kept")
        created = json.loads(lines[1])
        changed = list(lines)
        changed[1] = json.dumps({**created, "checksums": ["qqqqqqqq"] + created["checksums"][1:]}) + "\n"
        box.put(STAGES, "".join(changed[:2]))
        rc, out = create_run(box, recipient)
        if rc == 0 or "checksums differ" not in out or house_addresses(box) != house:
            problems.append(f"changed checksums: the rerun exited {rc}, not a stop: {out[-600:]}")
        box.put(STAGES, full)
        if sha(box, BACKUP) != backup or box.sh(f"cat {EVIDENCE}", check=False).stdout != evidence:
            problems.append("the backup or the evidence is not the journaled one after the resume cases")
    check("S5.6", "wallet_stages_resume_and_stop_as_stated", problems)


def scans(box):
    r = box.sh(f"cat {DURING}", check=False)
    return [json.loads(line) for line in r.stdout.splitlines()] if r.returncode == 0 else []


def scan_after(box):
    box.sh(f"rm -f {DURING}.after && python3 -I /usr/local/sbin/fbx-test-keyscan {MARKER} {SECRETS} {DURING}.after", check=False)
    r = box.sh(f"cat {DURING}.after", check=False)
    return json.loads(r.stdout) if r.returncode == 0 and r.stdout.strip() else {}


def restore_run(box, evidence, out, runtime=MEM):
    return wallet_run(box, "restore", BACKUP, AGE_KEY, evidence, out, env=f"ulimit -c unlimited && XDG_RUNTIME_DIR={runtime} PATH={SPY}:$PATH ")


def s5_7(box, recipient):
    problems = []
    if recipient is None:
        return ["age-keygen is not on the host, so no backup was made"], None, None
    head = box.sh(f"head -c 21 {BACKUP}; echo; stat -c '%a %U' {BACKUP}", check=False).stdout.splitlines()
    if head != ["age-encryption.org/v1", "400 root"]:
        problems.append(f"the backup begins and is held as {head}, not age-encryption.org/v1 at 400 root")
    box.sh(f"mkdir -p {MEM} {KEYS} {SPY} {DISK_RUNTIME} {SWAPPABLE} && mountpoint -q {MEM} || mount -t tmpfs -o noswap,size=512m,mode=0700 tmpfs {MEM}")
    box.sh(f"mountpoint -q {SWAPPABLE} || mount -t tmpfs -o size=512m,mode=0700 tmpfs {SWAPPABLE}")
    box.sh(f"mountpoint -q {KEYS} || mount -t tmpfs -o size=1m,mode=0700 tmpfs {KEYS}")
    box.sh("cat > /usr/local/sbin/fbx-test-keyscan", stdin=KEY_SCAN)
    box.sh(f"cat > /usr/local/sbin/fbx-test-keysecrets", stdin=KEY_SECRETS)
    box.sh(f"age -d -i {AGE_KEY} {BACKUP} | python3 -I /usr/local/sbin/fbx-test-keysecrets > {SECRETS}")
    box.sh(f"cat > {SPY}/bitcoin-cli && chmod 755 {SPY}/bitcoin-cli", stdin=f"""#!/bin/sh
case "$*" in *listdescriptors*) python3 -I /usr/local/sbin/fbx-test-keyscan {MARKER} {SECRETS} {DURING}
  for a in "$@"; do case "$a" in -datadir=*) d="${{a#-datadir=}}" ;; esac; done
  pid="$(cat "$d/regtest/bitcoind.pid" "$d/bitcoind.pid" 2>/dev/null | head -n 1)"
  echo "spy $(grep '^Max core file size' /proc/$$/limits | tr -s ' ')" >> {CORE_LOG}
  echo "bitcoind $(grep '^Max core file size' /proc/$pid/limits | tr -s ' ')" >> {CORE_LOG}
  if [ -e {SWAP_FLAG} ]; then rm -f {SWAP_FLAG}; cp -p {BACKUP} {BACKUP_ORIG}; chmod 0600 {BACKUP}; printf x >> {BACKUP}; chmod 0400 {BACKUP}; fi ;;
esac
exec /usr/local/bin/bitcoin-cli "$@"
""")
    secrets_held = json.loads(box.sh(f"cat {SECRETS}").stdout)
    if not secrets_held["raw"] or len(secrets_held["raw"]) != len(secrets_held["text"]):
        problems.append(f"the backup gave {len(secrets_held['text'])} private keys to look for, so no key scan could run")
    box.sh(f"rm -f {DURING} {RESTORED} && touch {MARKER} && sleep 1.1")
    box.sh(f"python3 -I -c 'import sys; open(sys.argv[2], \"wb\").write(bytes.fromhex(sys.argv[1]))' {secrets_held['raw'][0] if secrets_held['raw'] else '00'} "
           f"/var/lib/fbx-test/planted-key")
    planted = scan_after(box)
    box.sh("rm -f /var/lib/fbx-test/planted-key")
    if "/var/lib/fbx-test/planted-key" not in planted.get("found", []):
        problems.append(f"the key scan did not find the private key bytes planted on a disk-backed path: {planted}")
    box.sh(f"rm -f {DURING} && touch {MARKER} && sleep 1.1")
    nodes = box.sh("grep -lx bitcoind /proc/[0-9]*/comm 2>/dev/null | wc -l", check=False).stdout.strip()
    rc, out = restore_run(box, EVIDENCE, RESTORED, runtime=DISK_RUNTIME)
    if rc == 0 or "not memory-backed" not in out or box.sh(f"ls -A {DISK_RUNTIME}").stdout.strip() or box.exists(RESTORED):
        problems.append(f"a restore whose datadir would be on a disk ({DISK_RUNTIME}) exited {rc}, not a refusal before any node: {out[-500:]}")
    swaps = box.sh("tail -n +2 /proc/swaps | grep -c . || true", check=False).stdout.strip()
    if swaps in ("", "0"):
        problems.append("this host has no active swap, so a drill on a swappable tmpfs cannot be shown refused; run S5.7 on a host with swap")
    rc, out = restore_run(box, EVIDENCE, RESTORED, runtime=SWAPPABLE)
    if rc == 0 or "noswap" not in out or box.sh(f"ls -A {SWAPPABLE}").stdout.strip() or box.exists(RESTORED):
        problems.append(f"with swap active, a restore on a tmpfs without noswap ({SWAPPABLE}) exited {rc}, not a refusal before any node: {out[-500:]}")
    box.sh(f"rm -f {CORE_LOG}")
    rc, out = restore_run(box, EVIDENCE, RESTORED)
    if rc != 0 or "restore-verified: " not in out:
        problems.append(f"the restore drill exited {rc}: {out[-800:]}")
    cores = box.sh(f"cat {CORE_LOG}", check=False).stdout.splitlines()
    if len(cores) != 2 or any(line.split()[-3:-1] != ["0", "0"] for line in cores):
        problems.append(f"the drill's processes under a caller with ulimit -c unlimited have the core limits {cores}, not 0 soft and hard for the drill and its node")
    during = scans(box)
    if not during or any(not x.get("scanned") for x in during):
        problems.append(f"no key scan ran while the drill's node held the restored wallet: {during}")
    elif any(x["found"] for x in during):
        problems.append(f"while the drill ran, private key text or bytes were on disk-backed paths: {sorted({p for x in during for p in x['found']})}")
    after = scan_after(box)
    if not after or after.get("found") or box.sh(f"ls -A {MEM}").stdout.strip():
        problems.append(f"after the drill, private key text or bytes are on disk-backed paths, or its datadir is left: {after} {box.sh(f'ls -A {MEM}').stdout!r}")
    record = json.loads(box.sh(f"cat {EVIDENCE}", check=False).stdout or "{}")
    restored = json.loads(box.sh(f"cat {RESTORED}", check=False).stdout or "{}")
    want = {"stage": "restore-verified", "wallet": WALLET, "chain": "regtest", "backup_sha256": sha(box, BACKUP), "evidence_sha256": sha(box, EVIDENCE)}
    if {k: restored.get(k) for k in want} != want:
        problems.append(f"the restore evidence is {restored}, not {want}")
    if [record.get("house_address")] != house_addresses(box) or len(record.get("receive_addresses", [])) != 20:
        problems.append(f"the evidence names the house {record.get('house_address')} and {len(record.get('receive_addresses', []))} receive addresses, "
                        f"not the live wallet's house {house_addresses(box)} and 20")
    for address in record.get("receive_addresses", [])[:1] + record.get("receive_addresses", [])[-1:]:
        if json.loads(box.cli("getaddressinfo", address, wallet=WALLET).stdout).get("ismine") is not True:
            problems.append(f"the live wallet does not own the recorded receive address {address}")
    box.cli("-named", "createwallet", "wallet_name=fbx-test-other", "descriptors=true")
    other = box.cli("getnewaddress", wallet="fbx-test-other").stdout.strip()
    box.cli("unloadwallet", "fbx-test-other")
    receive = [d["desc"] for d in json.loads(box.cli("listdescriptors", "false", wallet=WALLET).stdout)["descriptors"]
               if d.get("active") and not d.get("internal") and d["desc"].startswith("wpkh(")]
    later = json.loads(box.cli("deriveaddresses", f"'{receive[0]}'", "'[25,25]'").stdout)[0] if len(receive) == 1 else other
    addresses = record.get("receive_addresses", [""] * 20)
    for label, changed, said in (
            ("another wallet's house address", {"house_address": other}, f"does not own {other}"),
            ("the first receive address 20 times", {"receive_addresses": addresses[:1] * 20}, "receive addresses 0-19 differ"),
            ("the first two receive addresses swapped", {"receive_addresses": addresses[1:2] + addresses[:1] + addresses[2:]}, "receive addresses 0-19 differ"),
            ("receive address 5 replaced by the wallet's own address 25", {"receive_addresses": addresses[:5] + [later] + addresses[6:]}, "receive addresses 0-19 differ")):
        box.put("/var/lib/fbx-test/evidence-case.json", json.dumps({**record, **changed}))
        rc, out = restore_run(box, "/var/lib/fbx-test/evidence-case.json", "/var/lib/fbx-test/restore-case.json")
        if rc == 0 or said not in out or box.exists("/var/lib/fbx-test/restore-case.json"):
            problems.append(f"a restore against evidence naming {label} exited {rc}, not refused with {said!r} and no restore evidence: {out[-600:]}")
    box.sh(f"rm -f {BACKUP_ORIG} && touch {SWAP_FLAG}")
    rc, out = restore_run(box, EVIDENCE, "/var/lib/fbx-test/restore-swapped.json")
    swapped = json.loads(box.sh("cat /var/lib/fbx-test/restore-swapped.json", check=False).stdout or "{}")
    original = sha(box, BACKUP_ORIG)
    if rc != 0 or not original or swapped.get("backup_sha256") != original or swapped.get("backup_sha256") == sha(box, BACKUP):
        problems.append(f"with the on-disk backup replaced between the decrypt and the hash, the drill exited {rc} and its proof names "
                        f"{swapped.get('backup_sha256')!r}, not the restored copy's {original!r}: {out[-400:]}")
    box.sh(f"test -f {BACKUP_ORIG} && cp -p {BACKUP_ORIG} {BACKUP}", check=False)
    left = box.sh("grep -lx bitcoind /proc/[0-9]*/comm 2>/dev/null | wc -l", check=False).stdout.strip()
    if left != nodes:
        problems.append(f"{left} bitcoind processes run after the restore drills, not the {nodes} before them")
    proof = {"backup_sha256": restored.get("backup_sha256"), "evidence_sha256": restored.get("evidence_sha256")} if not problems else None
    return problems, proof, ({"backup_sha256": swapped.get("backup_sha256"), "evidence_sha256": swapped.get("evidence_sha256")} if original else None)


def restore_gate(box, custody_image, journal, restore, swapped):
    problems = []
    if restore is None or swapped is None:
        return ["no restore evidence, so the custody play's gate was not tested"]
    for label, given, replaced in (("no restore evidence", None, False), ("restore evidence of another backup", {**restore, "backup_sha256": "0" * 64}, False),
                                   ("restore evidence of another wallet evidence", {**restore, "evidence_sha256": "0" * 64}, False),
                                   ("the proof of a drill whose on-disk backup was replaced during it, against the replaced file", swapped, True)):
        if replaced:
            box.sh(f"cp -p {BACKUP} {BACKUP_ORIG} && chmod 0600 {BACKUP} && printf x >> {BACKUP} && chmod 0400 {BACKUP}")
        rc, out = custody_play(box, custody_image, journal, restore=given)
        if replaced:
            box.sh(f"cp -p {BACKUP_ORIG} {BACKUP}")
        made = box.sh(f"ls -d /etc/fbx-custody/service.env /etc/systemd/system/fbx-custody.service /usr/local/lib/fbx/custody-passphrase 2>/dev/null; "
                      f"getent passwd {USER}; getent group {AGENT}", check=False).stdout.strip()
        if rc == 0 or made:
            problems.append(f"the custody play with {label} exited {rc} and made {made!r}, not a refusal before any change: {out[-600:]}")
    return problems


def custody_tls(box, server_ca, custody):
    box.sh(f"install -d -m 0755 /etc/fbx-custody {TLS_DIR}")
    for src, name in ((server_ca, "server-ca.pem"), (custody["pem"], "client.pem"), (custody["key"], "client.key")):
        host_play.docker("cp", str(src), f"{box.host.name}:{TLS_DIR}/{name}")
    box.sh(f"chown root:root {TLS_DIR}/* && chmod 0600 {TLS_DIR}/client.key && chmod 0644 {TLS_DIR}/*.pem")


def load_image(box, image):
    up = box.sh(f"for i in $(seq 1 {BOUND_S}); do systemctl is-active --quiet docker && docker info >/dev/null 2>&1 && exit 0; sleep 1; done; exit 1",
                check=False, timeout=BOUND_S + 30)
    if up.returncode != 0:
        fail("Docker did not start in the test host")
    saved = subprocess.Popen(["docker", "save", image], stdout=subprocess.PIPE)
    loaded = subprocess.run(["docker", "exec", "-i", box.host.name, "docker", "load", "-q"], stdin=saved.stdout, capture_output=True, text=True,
                            timeout=900, check=False)
    saved.stdout.close()
    if saved.wait(timeout=900) != 0 or loaded.returncode != 0:
        fail(f"loading {image} into the test host failed: {loaded.stderr[-500:]}")
    box.sh(f"docker tag {image} {REGISTRY}:test && docker rmi {image} >/dev/null")
    digest = box.sh(f"docker image inspect --format '{{{{.Id}}}}' {REGISTRY}:test").stdout.strip()
    repo = json.loads(box.sh(f"docker image inspect --format '{{{{json .RepoDigests}}}}' {REGISTRY}:test").stdout)
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", digest) or f"{REGISTRY}@{digest}" not in repo:
        fail(f"the loaded image has the id {digest!r} and the digests {repo}, not one digest under {REGISTRY}")
    return f"{REGISTRY}@{digest}"


def custody_play(box, custody_image, journal, check_mode=False, restore=None):
    extra = {"cert_instance_id": host_play.INSTANCE, "custody_image": custody_image, "custody_journal": journal, "custody_rail": RAIL,
             "custody_aws": "/usr/local/bin/aws", "custody_explorer_url": EXPLORER_URL}
    if restore is not None:
        extra["custody_restore"] = restore
    args = ["exec", box.host.name, "ansible-playbook", "-i", "/etc/fbx-test/inventory", CUSTODY_PLAY, "-e", json.dumps(extra), "--skip-tags", "cloudwatch"]
    if check_mode:
        args.append("--check")
    r = host_play.docker(*args, check=False, timeout=1800)
    out = r.stdout + r.stderr
    box.sh("cat >> /var/lib/fbx-test/play.log", stdin=out)
    return r.returncode, out


def peers_and_explorer(box):
    for n, port in enumerate(PEER_PORTS, 1):
        box.sh(f"install -d -o {NODE_USER} -g {NODE_USER} -m 0700 /var/lib/fbx-test/peer{n} && runuser -u {NODE_USER} -- /usr/local/bin/bitcoind -regtest "
               f"-datadir=/var/lib/fbx-test/peer{n} -port={port} -rpcport={port + 1} -bind=127.0.0.1 -listen=1 -disablewallet -daemonwait > /dev/null")
        box.cli("addnode", f"127.0.0.1:{port}", "add")
    box.cli("-named", "createwallet", "wallet_name=fbx-test-miner", "descriptors=true")
    miner = box.cli("getnewaddress", wallet="fbx-test-miner").stdout.strip()
    box.cli("generatetoaddress", "1", miner)
    box.sh("cat > /usr/local/sbin/fbx-test-explorer", stdin=EXPLORER)
    set_explorer(box, 0)
    host_play.docker("exec", "-d", box.host.name, "python3", "-I", "/usr/local/sbin/fbx-test-explorer")
    deadline = time.monotonic() + BOUND_S
    while time.monotonic() < deadline:
        if json.loads(box.cli("getnetworkinfo").stdout).get("connections", 0) >= 4 and \
                box.sh(f"python3 -I -c \"import socket, urllib.request as u; idle = socket.create_connection(('127.0.0.1', {EXPLORER_PORT})); "
                       f"u.urlopen('{EXPLORER_URL}', timeout=2); idle.close()\"", check=False).returncode == 0:
            return True
        time.sleep(1)
    return False


def set_explorer(box, ahead):
    height = int(box.cli("getblockcount").stdout.strip())
    box.put("/etc/fbx-test/explorer-height", f"{height + ahead}\n", mode="0644")


def box_clock(box):
    return float(box.sh("date +%s.%N").stdout.strip())


def health(box):
    fresh = int(box_clock(box)) + 1
    while box_clock(box) < fresh:
        time.sleep(0.1)
    started = box.sh("systemctl reset-failed fbx-custody-health.service && systemctl start fbx-custody-health.service", check=False)
    if started.returncode != 0:
        return {"start": started.returncode, "detail": (started.stdout + started.stderr).strip()[-200:]}
    line = box.sh(f"tail -n 1 {HEALTH}", check=False).stdout.strip()
    try:
        got = json.loads(line)
    except ValueError:
        return {"unreadable": line[:200]}
    if not isinstance(got.get("time"), int) or got["time"] < fresh:
        return {"stale": got, "detail": f"the last health line is not stamped at or after {fresh}, the second after this call began"}
    return got


def health_until(box, cause, bound):
    deadline = time.monotonic() + bound
    got = {}
    while time.monotonic() < deadline:
        got = health(box)
        if got.get("healthy") == 0 and got.get("cause") in cause:
            return got
        time.sleep(5)
    return got


def forwarder_pids(box):
    return box.sh("for p in /proc/[0-9]*; do tr '\\0' ' ' < $p/cmdline 2>/dev/null | grep -q '^python3 -I /usr/local/sbin/fbx-test-forward ' && echo ${p#/proc/}; done; true",
                  check=False).stdout.split()


def s5_8(box, ready, exchange_port, gw, work):
    problems = []
    if not ready:
        check("S5.8", "health_is_zero_for_each_cause", ["the four peers and the explorer stub did not come up, so no health was tested"])
        return
    got = health(box)
    if got.get("healthy") != 1 or not isinstance(got.get("cert_days"), int) or got["cert_days"] < 300:
        problems.append(f"a healthy host gives {got}, not healthy 1 with about a year of cert_days")
    box.sh("systemctl stop fbx-custody", check=False)
    got = health(box)
    if got.get("healthy") != 0 or got.get("cause") != "unit":
        problems.append(f"the unit stopped gives {got}, not cause unit")
    offset = box.log_size()
    box.sh("systemctl start fbx-custody", check=False)
    if not box.lease_after(offset):
        problems.append(f"the service did not hold the lease again after its start: {box.tail()}")
    for pid in forwarder_pids(box):
        box.sh(f"kill {pid}", check=False)
    got = health_until(box, ("lease", "unit"), LEASE_BOUND_S + 60)
    if got.get("healthy") != 0 or got.get("cause") not in ("lease", "unit"):
        problems.append(f"the exchange gone gives {got} within {LEASE_BOUND_S + 60} s, not healthy 0 for the lease")
    else:
        notes["S5.8"] = "exchange gone: saw " + ("a stale lease (cause lease)" if got["cause"] == "lease" else "a stopped unit (cause unit)")
    host_play.docker("exec", "-d", box.host.name, "python3", "-I", "/usr/local/sbin/fbx-test-forward", INTERNAL_IP, gw, str(exchange_port))
    offset = box.log_size()
    if box.active() != "active":
        box.sh("systemctl restart fbx-custody", check=False)
    if not box.lease_after(offset, RESTART_S + LEASE_BOUND_S):
        problems.append(f"the service did not hold the lease again once the exchange was back: {box.tail()}")
    paused = box.sh("docker pause fbx-custody", check=False).returncode == 0
    try:
        got = health_until(box, ("lease",), LEASE_BOUND_S + 30)
    finally:
        box.sh("docker unpause fbx-custody", check=False)
    if not paused or got.get("cause") != "lease":
        problems.append(f"a stale lease line (the container paused) gives {got}, not cause lease")
    offset = box.log_size()
    if not box.lease_after(offset):
        problems.append(f"the service did not say lease held after its pause: {box.tail()}")
    box.cli("setnetworkactive", "false")
    got = health(box)
    box.cli("setnetworkactive", "true")
    if got.get("cause") != "peers":
        problems.append(f"the node with setnetworkactive false gives {got}, not cause peers")
    deadline = time.monotonic() + BOUND_S
    while time.monotonic() < deadline and json.loads(box.cli("getnetworkinfo").stdout).get("connections", 0) < 4:
        for port in PEER_PORTS:
            box.cli("addnode", f"127.0.0.1:{port}", "onetry", check=False)
        time.sleep(2)
    set_explorer(box, 3)
    got = health(box)
    set_explorer(box, 0)
    if got.get("cause") != "tip":
        problems.append(f"an explorer 3 blocks ahead gives {got}, not cause tip")
    near = work / "near-expiry.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(work / "near-expiry.key"),
                    "-out", str(near), "-days", "29", "-subj", "/CN=fbx-test-near-expiry"], check=True, capture_output=True)
    box.sh(f"cp -p {TLS_DIR}/client.pem /var/lib/fbx-test/client.pem.kept")
    host_play.docker("cp", str(near), f"{box.host.name}:{TLS_DIR}/client.pem")
    try:
        got = health(box)
    finally:
        box.sh(f"cp -p /var/lib/fbx-test/client.pem.kept {TLS_DIR}/client.pem")
    if got.get("cause") != "cert" or got.get("cert_days") not in (28, 29):
        problems.append(f"a client certificate 29 days from expiry gives {got}, not cause cert with cert_days 28 or 29")
    got = health(box)
    if got.get("healthy") != 1:
        problems.append(f"the host restored gives {got}, not healthy 1")
    timers = box.sh("systemctl is-enabled fbx-custody-health.timer; systemctl is-active fbx-custody-health.timer; "
                    "systemctl show -p TimersMonotonic --value fbx-custody-health.timer", check=False).stdout
    if not timers.startswith("enabled\nactive\n") or "OnUnitActiveUSec=1min" not in timers.replace(" ", ""):
        problems.append(f"fbx-custody-health.timer is not enabled, active and every minute: {timers!r}")
    check("S5.8", "health_is_zero_for_each_cause", problems)


def s5_9(box):
    problems = []
    try:
        shipped = json.loads(box.sh(f"cat {CW_CUSTODY}", check=False).stdout)["logs"]["logs_collected"]["files"]["collect_list"]
    except (ValueError, KeyError, TypeError):
        shipped = []
    got = sorted((x.get("file_path"), x.get("log_group_name"), x.get("log_stream_name")) for x in shipped)
    want = sorted((path, SERVICE_GROUP, "{instance_id}") for path in (LOG, HEALTH, UNLOCK))
    if got != want:
        problems.append(f"the CloudWatch agent's custody configuration ships {got}, not {want}")
    modes = box.sh(f"stat -c '%n %a %U %G' /var/log/fbx-custody {LOG} {HEALTH} {UNLOCK}", check=False).stdout.splitlines()
    want_modes = [f"/var/log/fbx-custody 750 root {AGENT}", f"{LOG} 640 root {AGENT}", f"{HEALTH} 640 root {AGENT}", f"{UNLOCK} 640 root {AGENT}"]
    if modes != want_modes:
        problems.append(f"the shipped logs are {modes}, not {want_modes}: the agent's group reads them, nobody else")
    if box.sh(f"getent group {AGENT}", check=False).returncode != 0:
        problems.append(f"the custody play left no group {AGENT}, the CloudWatch agent's")
    else:
        box.sh(f"id {AGENT} > /dev/null 2>&1 || useradd -r -M {AGENT} -d /home/{AGENT} -g {AGENT} -s /usr/sbin/nologin")
        box.sh("id fbx-test-other > /dev/null 2>&1 || useradd -r -M fbx-test-other -s /usr/sbin/nologin")
        for path in (LOG, HEALTH, UNLOCK):
            if box.sh(f"setpriv --reuid {AGENT} --regid {AGENT} --init-groups cat {path} > /dev/null", check=False).returncode != 0:
                problems.append(f"the agent's user {AGENT} cannot read {path}")
            if box.sh(f"setpriv --reuid fbx-test-other --regid fbx-test-other --init-groups cat {path} > /dev/null 2>&1", check=False).returncode == 0:
                problems.append(f"another unprivileged user reads {path}")
    tf = (ROOT / "deploy" / "pilot-cert" / "terraform" / "alarms.tf").read_text()
    page = re.search(r'resource "aws_cloudwatch_log_metric_filter" "page" \{(.*?)\n\}', tf, re.S)
    if not page or r'pattern        = "\"page rail=\""' not in page.group(1) or "aws_cloudwatch_log_group.service.name" not in page.group(1):
        problems.append("the page metric filter is not the term \"page rail=\" on the service log group")
    quiet = box.sh(f"grep -v '^page rail=' {LOG} | grep -c 'page rail=' || true", check=False).stdout.strip()
    if quiet not in ("", "0"):
        problems.append(f"{quiet} service lines hold the term page rail= other than at their start")
    check("S5.9", "page_alarm_stays_ok_when_quiet_and_fires_on_a_page", problems)


def s5_10(box, wrong):
    problems = []

    def probe():
        rc = box.sh("systemctl start fbx-custody-passphrase.service", check=False).returncode
        line = box.sh(f"tail -n 1 {UNLOCK}", check=False).stdout.strip()
        try:
            return rc, json.loads(line)
        except ValueError:
            return rc, {"unreadable": line[:200]}

    rc, got = probe()
    if got.get("unlock") != 1 or box.unlocked_until() != 0:
        problems.append(f"the probe with the right passphrase exited {rc} and wrote {got}, the wallet unlocked_until {box.unlocked_until()}")
    box.sh(f"cp -p {PASSPHRASE} /var/lib/fbx-test/passphrase.kept && install -m 0400 -o {USER} -g {USER} /etc/fbx-test/wrong-passphrase {PASSPHRASE}")
    try:
        rc, got = probe()
    finally:
        box.sh(f"cp -p /var/lib/fbx-test/passphrase.kept {PASSPHRASE} && rm -f /var/lib/fbx-test/passphrase.kept")
    if rc == 0 or got.get("unlock") != 0:
        problems.append(f"the probe with a wrong passphrase exited {rc} and wrote {got}, not a failure with unlock 0")
    if box.unlocked_until() != 0:
        problems.append("the wallet is not locked after the wrong probe")
    timers = box.sh("systemctl is-enabled fbx-custody-passphrase.timer; systemctl is-active fbx-custody-passphrase.timer; "
                    "systemctl show -p TimersMonotonic --value fbx-custody-passphrase.timer", check=False).stdout
    if not timers.startswith("enabled\nactive\n") or "OnUnitActiveUSec=15min" not in timers.replace(" ", ""):
        problems.append(f"fbx-custody-passphrase.timer is not enabled, active and every 15 minutes: {timers!r}")
    check("S5.10", "unlock_probe_fails_on_a_wrong_passphrase_and_leaves_the_wallet_locked", problems)


def s5_1(box, custody_image, offset):
    problems = []
    if not box.lease_after(offset):
        problems.append(f"no 'lease held' line in {LOG} within {LEASE_BOUND_S} s of the start: {box.tail()}")
    if box.active() != "active":
        problems.append(f"fbx-custody is {box.active()!r}, not active: {box.tail()}")
    unit = box.sh("systemctl cat fbx-custody", check=False).stdout
    if f" {custody_image}" not in unit or "--pull never" not in unit:
        problems.append(f"the unit does not start {custody_image} by digest with --pull never")
    inspect = box.sh("docker inspect fbx-custody", check=False)
    if inspect.returncode != 0:
        problems.append("no container fbx-custody runs")
    else:
        got = json.loads(inspect.stdout)[0]
        if got["Config"]["Image"] != custody_image or got["Image"] != custody_image.rsplit("@", 1)[1]:
            problems.append(f"the container runs {got['Config']['Image']} ({got['Image']}), not {custody_image}")
    check("S5.1", "the_unit_starts_the_image_by_digest_and_says_lease_held", problems)


def s5_2(box):
    problems = []
    ids = {}
    for name in (USER, NODE_USER):
        r = box.sh(f"getent passwd {name} | cut -d: -f3,4", check=False).stdout.strip()
        ids[name] = r.split(":") if r else ["", ""]
    uid, gid = ids[USER]
    node_gid = ids[NODE_USER][1]
    inspect = box.sh("docker inspect fbx-custody", check=False)
    if inspect.returncode != 0 or not uid:
        check("S5.2", "the_container_user_reads_the_passphrase_and_cookie_and_nothing_else", [f"no container or no user {USER}"])
        return
    got = json.loads(inspect.stdout)[0]
    hc = got["HostConfig"]
    if got["Config"]["User"] != f"{uid}:{gid}":
        problems.append(f"docker inspect User is {got['Config']['User']!r}, not {uid}:{gid}")
    if hc.get("GroupAdd") != [node_gid]:
        problems.append(f"GroupAdd is {hc.get('GroupAdd')}, not [{node_gid}] ({NODE_USER})")
    if not hc.get("ReadonlyRootfs") or hc.get("CapDrop") != ["ALL"] or "no-new-privileges" not in (hc.get("SecurityOpt") or []) \
            or hc.get("NetworkMode") != "host":
        problems.append(f"the container is not read-only, ALL capabilities dropped, no-new-privileges, host network: {hc.get('ReadonlyRootfs')} "
                        f"{hc.get('CapDrop')} {hc.get('SecurityOpt')} {hc.get('NetworkMode')}")
    mounts = sorted((m["Source"], m["Destination"], m["RW"]) for m in got["Mounts"])
    want = sorted([(TLS_DIR, TLS_DIR, False), (RUN_DIR, RUN_DIR, False), ("/run/bitcoin-testnet4", "/run/bitcoin-testnet4", False)])
    if mounts != want:
        problems.append(f"the mounts are {mounts}, not {want}")
    pid = got["State"]["Pid"]
    status = box.sh(f"cat /proc/{pid}/status", check=False).stdout
    fields = dict(line.split(":", 1) for line in status.splitlines() if ":" in line)
    if fields.get("Uid", "").split() != [uid] * 4 or fields.get("Gid", "").split() != [gid] * 4 or sorted(fields.get("Groups", "").split()) != sorted([gid, node_gid]):
        problems.append(f"the service process has Uid {fields.get('Uid')}, Gid {fields.get('Gid')}, Groups {fields.get('Groups')}, "
                        f"not {uid}, {gid} and its own group with {node_gid} alone")
    for path in (PASSPHRASE, COOKIE, f"{TLS_DIR}/client.key"):
        if box.sh(f"docker exec fbx-custody sh -c 'cat {path} > /dev/null'", check=False).returncode != 0:
            problems.append(f"the container user cannot read {path}")
    readable = box.sh(f"setpriv --reuid {uid} --regid {gid} --groups {node_gid} --inh-caps=-all --bounding-set=-all "
                      f"find {RUN_DIR} /run/bitcoin-testnet4 {MOUNT} /etc/fbx-custody /root -type f -readable 2>/dev/null || true",
                      check=False).stdout.split()
    want = sorted([PASSPHRASE, COOKIE, f"{TLS_DIR}/client.key", f"{TLS_DIR}/client.pem", f"{TLS_DIR}/server-ca.pem", "/etc/fbx-custody/service.env"])
    if sorted(readable) != want:
        problems.append(f"the service's user and groups read {sorted(readable)}, not {want}")
    modes = box.sh(f"stat -c '%n %a %U %G' {RUN_DIR} {PASSPHRASE} {TLS_DIR}/client.key", check=False).stdout.splitlines()
    want = [f"{RUN_DIR} 700 {USER} {USER}", f"{PASSPHRASE} 400 {USER} {USER}", f"{TLS_DIR}/client.key 400 {USER} {USER}"]
    if modes != want:
        problems.append(f"the runtime directory, passphrase and client key are {modes}, not {want}")
    check("S5.2", "the_container_user_reads_the_passphrase_and_cookie_and_nothing_else", problems)


def s5_3(box):
    problems = []
    if not box.exists(PASSPHRASE):
        problems.append(f"{PASSPHRASE} is missing while the service runs")
    box.sh("systemctl stop fbx-custody", check=False)
    if box.exists(PASSPHRASE):
        problems.append(f"{PASSPHRASE} is still there after systemctl stop")
    if box.sh("docker ps -aq --filter name=^fbx-custody$").stdout.strip():
        problems.append("the container is still there after systemctl stop")
    offset = box.log_size()
    box.sh("systemctl start fbx-custody", check=False)
    if not box.exists(PASSPHRASE) or not box.lease_after(offset):
        problems.append(f"a start after the stop did not bring the passphrase back and say lease held: {box.tail()}")
    killed = box.sh("docker kill fbx-custody", check=False).returncode == 0
    deadline = time.monotonic() + RESTART_S - 5
    seen = ""
    while time.monotonic() < deadline:
        seen = box.sh("systemctl show -p ActiveState -p SubState --value fbx-custody", check=False).stdout.split()
        if seen == ["activating", "auto-restart"]:
            break
        time.sleep(0.5)
    if not killed or seen != ["activating", "auto-restart"]:
        problems.append(f"after the container was killed the unit is {seen}, not waiting to restart")
    elif box.exists(PASSPHRASE):
        problems.append(f"{PASSPHRASE} is there while the unit waits to restart after its container died")
    offset = box.log_size()
    if not box.lease_after(offset, RESTART_S + LEASE_BOUND_S):
        problems.append(f"the unit did not restart and say lease held within {RESTART_S + LEASE_BOUND_S} s: {box.tail()}")
    check("S5.3", "passphrase_exists_only_while_the_service_runs", problems)


def s5_4(box, right, wrong):
    problems = []
    box.put("/etc/fbx-test/ssm-answer", wrong + "\n")
    offset = box.log_size()
    started = box.sh("systemctl restart fbx-custody", check=False).returncode
    time.sleep(2)
    if started == 0 or box.active() == "active":
        problems.append(f"a start with a wrong passphrase exited {started} and the unit is {box.active()!r}")
    if box.sh("docker ps -aq --filter name=^fbx-custody$").stdout.strip():
        problems.append("a container runs although the passphrase is wrong")
    if box.exists(PASSPHRASE):
        problems.append(f"{PASSPHRASE} is left after the refused start")
    if box.unlocked_until() != 0:
        problems.append("the wallet is not locked after the refused start")
    if box.sh(f"tail -c +{offset + 1} {LOG} | grep -c '^lease ' || true", check=False).stdout.strip() not in ("", "0"):
        problems.append("the service said a lease line after a refused start")
    box.put("/etc/fbx-test/ssm-answer", right + "\n")
    offset = box.log_size()
    box.sh("systemctl restart fbx-custody", check=False)
    if not box.lease_after(offset):
        problems.append(f"the right passphrase did not start the service again: {box.tail()}")
    check("S5.4", "a_wrong_passphrase_fails_the_start", problems)


def s5_5(box):
    problems = []

    def on_host(argv, program):
        r = host_play.docker("exec", "-i", box.host.name, *argv, check=False, timeout=900, stdin=program)
        return r.returncode, r.stdout + r.stderr

    values = ["/etc/fbx-test/right-passphrase", "/etc/fbx-test/wrong-passphrase"]
    files = ["/var/lib/fbx-test/play.log", WALLET_LOG]
    trees = [f"{MOUNT}/backup"]
    box.cli("-named", "createwallet", "wallet_name=fbx-test-plant", "descriptors=true")
    box.sh(f"runuser -u {NODE_USER} -- /usr/local/bin/bitcoin-cli -datadir={MOUNT} -rpcwallet=fbx-test-plant listdescriptors true > /tmp/fbx-planted-descriptor")
    box.cli("unloadwallet", "fbx-test-plant")
    planter = box.sh("setsid sh -c 'FBX_PLANTED=\"$(cat /etc/fbx-test/right-passphrase)\" exec sleep 600' > /dev/null 2>&1 < /dev/null & echo $!").stdout.strip()
    rc, out = secret_paths.cert_host_scan(on_host, values, files, trees)
    if rc == 0 or "FOUND /tmp/fbx-planted-descriptor" not in out:
        problems.append(f"the scan did not find the private descriptor planted in /tmp: {out[-800:]}")
    if f"FOUND /proc/{planter}/environ" not in out:
        problems.append(f"the scan did not find the passphrase planted in process {planter}'s environment: {out[-800:]}")
    box.sh(f"kill {planter}; rm -f /tmp/fbx-planted-descriptor", check=False)
    rc, out = secret_paths.cert_host_scan(on_host, values, files, trees)
    if rc != 0:
        problems.append(f"the passphrase or a private key is in a place the service, the play or the logs wrote: {out[-1500:]}")
    for group in secret_paths.CERT_HOST_REQUIRED + files + trees:
        if f"PASS {group}" not in out.splitlines():
            problems.append(f"the scan did not read {group}")
    if box.sh("grep -c . /etc/fbx-custody/service.env", check=False).returncode != 0 or \
            box.sh("grep -qF -f /etc/fbx-test/right-passphrase /etc/fbx-custody/service.env", check=False).returncode == 0:
        problems.append("/etc/fbx-custody/service.env is missing or holds the passphrase")
    check("S5.5", "no_secret_in_argv_environ_inspect_logs_or_backup_output", problems)


def main():
    host_play.fail = fail
    image = os.environ.get("FBX_CUSTODY_IMAGE")
    if not image:
        fail("FBX_CUSTODY_IMAGE is required: the fbx-custody service image, built with `docker build -t fbx-custody:<commit> <fbx-custody checkout>`")
    for tool in ("docker", "cargo", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    if subprocess.run(["docker", "image", "inspect", image], capture_output=True, check=False).returncode != 0:
        fail(f"FBX_CUSTODY_IMAGE names {image}, which this Docker does not hold")
    for path in (CERT / "ansible" / "custody.yml", CERT / "cert-ca.sh"):
        if not path.is_file():
            fail(f"{path.relative_to(ROOT)} is missing")
    exe = tls.exchange_binary()
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    network = f"{run}-net"
    test_image = None
    host = None
    try:
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            os.chmod(work, 0o700)
            right, wrong = secrets.token_hex(32), secrets.token_hex(32)
            cert = tls.Ca(work, "cert-ca")
            cert.call("init")
            server = cert.leaf("server", "internal")
            custody = cert.leaf("custody", "custody-client")
            operator = cert.leaf("operator", "operator-client")
            feed_url, feed_ca = tls.feed(work)
            tlsd = tls.tls_dir(cert, work, "cert-tls", server, custody["printed"] or custody["spki"], operator["printed"] or operator["spki"])
            host_play.docker("network", "create", network)
            test_image = host_play.build(run)
            host = host_play.Host(run, test_image, ["--network", network, "--mount", "type=volume,dst=/var/lib/docker",
                                                     "--mount", "type=volume,dst=/var/lib/containerd"])
            gw = gateway(network)
            exchange = tls.Exchange(exe, work, "cert-service", feed_url, feed_ca, tlsd)
            exchange.env["FBX_CUSTODY_LISTEN"] = f"{gw}:0"
            exchange.env["FBX_LAUNCH_TERMS"] = str(launch_terms(work))
            exchange.serve()
            deadline, answer = time.monotonic() + tls.START_BOUND_S, None
            while time.monotonic() < deadline:
                answer = tls.ask(exchange.custody, tlsd["server_ca"], custody, host=gw)
                if answer[0] == 200:
                    break
                time.sleep(0.5)
            if answer[0] != 200:
                fail(f"the exchange's custody listener on {gw} did not answer GET journal: {answer}")
            journal = json.loads(answer[2])["launch"]
            host.seed()
            box = Box(host)
            box.sh("cat > /usr/local/bin/aws && chmod 755 /usr/local/bin/aws", stdin=FAKE_AWS)
            box.put("/etc/fbx-test/ssm-answer", right + "\n")
            box.put("/etc/fbx-test/right-passphrase", right + "\n")
            box.put("/etc/fbx-test/wrong-passphrase", wrong + "\n")
            host_play.docker("cp", "-L", str(host_play.fetch(AWS_ZIP_URL, AWS_ZIP)), f"{host.name}:/var/cache/fbx/{AWS_ZIP}")
            box.sh(f"ip addr add {INTERNAL_IP}/32 dev lo && cat > /usr/local/sbin/fbx-test-forward", stdin=FORWARD)
            host_play.docker("exec", "-d", host.name, "python3", "-I", "/usr/local/sbin/fbx-test-forward", INTERNAL_IP, gw, str(exchange.custody))
            node(box)
            ready = peers_and_explorer(box)
            recipient = age_identity(box)
            s5_6(box, recipient, right)
            s5_7_problems, restore, swapped = s5_7(box, recipient)
            if wallet_info(box).get("unlocked_until") != 0:
                drop_wallet(box)
                operators_wallet(box, right)
            custody_tls(box, tlsd["server_ca"], custody)
            custody_image = load_image(box, image)
            check("S5.7", "the_backup_restores_the_same_addresses", s5_7_problems + restore_gate(box, custody_image, journal, restore, swapped))
            offset = box.log_size()
            rc, out = custody_play(box, custody_image, journal, restore=restore)
            if rc != 0:
                fail(f"the custody play exited {rc}: {out[-2500:]}")
            s5_1(box, custody_image, offset)
            s5_2(box)
            s5_3(box)
            s5_4(box, right, wrong)
            s5_5(box)
            s5_8(box, ready, exchange.custody, gw, work)
            s5_9(box)
            s5_10(box, wrong)
    finally:
        if host is not None:
            host.sh("systemctl stop fbx-custody", check=False, timeout=300)
            host.detach()
        tls.undo_all()
        names = host_play.docker("ps", "-aq", "--filter", f"name=^{run}-", check=False).stdout.split()
        if names:
            host_play.docker("rm", "-f", "-v", *names, check=False, timeout=300)
        host_play.docker("network", "rm", network, check=False)
        if test_image:
            host_play.docker("image", "rm", test_image, check=False)
    failed = 0
    for number, name, problems in sorted(results, key=lambda r: [int(x) for x in r[0].removeprefix("S").split(".")]):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}" + (f" ({notes[number]})" if number in notes else ""))
    want = {"S5.1", "S5.2", "S5.3", "S5.4", "S5.5", "S5.6", "S5.7", "S5.8", "S5.9", "S5.10"}
    if failed or {number for number, _, _ in results} != want:
        sys.exit(1)


if __name__ == "__main__":
    main()
