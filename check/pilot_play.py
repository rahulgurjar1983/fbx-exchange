import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import jinja2
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_compose

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"
AWS = DEPLOY / "aws"
CONFIG = "/root/.config/fbx"
INVITES = f"{CONFIG}/pilot-invites"
SMTP = f"{CONFIG}/pilot-ses-smtp.yml"
TARGET = "/opt/fbx/state/secrets/kratos.smtp.yml"
TERMS_LOCAL = f"{CONFIG}/pilot-launch-terms.json"
RECIPIENTS = f"{CONFIG}/pilot-recovery-recipients"
BECH32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
GENERATOR = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)


def _polymod(values):
    chk = 1
    for value in values:
        top = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ value
        for i in range(5):
            chk ^= GENERATOR[i] if ((top >> i) & 1) else 0
    return chk


def _age_recipient(payload):
    hrp = "age"
    values = [BECH32.index(c) for c in payload]
    check = _polymod([ord(c) >> 5 for c in hrp] + [0] + [ord(c) & 31 for c in hrp] + values + [0] * 6) ^ 1
    return hrp + "1" + payload + "".join(BECH32[(check >> 5 * (5 - i)) & 31] for i in range(6))


AGE_RECIPIENT = _age_recipient("q" * 52)
TERMS_HOST = "/opt/fbx/state/secrets/launch-terms.json"
TERMS_OVERLAY = "compose.pilot-terms.yaml"
TERMS_WORD = "$FBX_TERMS_COMPOSE"
TERMS_FILES = f"-f {TERMS_OVERLAY}"
TERMS_TARGET = "/run/fbx-launch/terms.json"
TERMS_RULE = "The launch terms match the host's journal"
SYSTEMCTL_SHIM = (
    "#!/bin/sh\n"
    "echo \"$*\" >> /var/log/systemctl.calls\n"
    "case \"$1\" in\n"
    "  stop|restart) ids=$(docker ps -aq --filter label=com.docker.compose.project=fbx); [ -z \"$ids\" ] || docker rm -f $ids >/dev/null ;;\n"
    "  show) printf 'LoadState=loaded\\nActiveState=inactive\\n' ;;\n"
    "esac\n"
)
PILOT_ACCOUNT = "688090942172"
IMDS_STAND_IN = r"""
import http.server, json
TOKEN = "fbx-test-imds-token"
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass
    def reply(self, code, body):
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_PUT(self):
        if self.path == "/latest/api/token" and self.headers.get("X-aws-ec2-metadata-token-ttl-seconds"):
            return self.reply(200, TOKEN.encode())
        self.reply(403, b"")
    def do_GET(self):
        account = open("/run/fbx-test-imds-account").read().strip()
        if self.path != "/latest/dynamic/instance-identity/document" or self.headers.get("X-aws-ec2-metadata-token") != TOKEN or account == "none":
            return self.reply(404, b"")
        doc = {"accountId": account, "region": "us-east-1", "instanceId": "i-0123456789abcdef0", "architecture": "x86_64"}
        self.reply(200, json.dumps(doc, indent=2).encode())
http.server.HTTPServer(("169.254.169.254", 80), H).serve_forever()
"""
PROXY_STAND_IN = r"""
import http.server, json
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass
    def reply(self, body):
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_PUT(self):
        self.reply(b"proxy-token")
    def do_GET(self):
        self.reply(json.dumps({"accountId": "688090942172", "region": "us-east-1"}).encode())
http.server.HTTPServer(("127.0.0.1", 3128), H).serve_forever()
"""
DOCKER_RECORDER = "#!/usr/bin/python3\nimport json, sys\nopen('/var/log/docker.calls', 'a').write(json.dumps(sys.argv[1:]) + '\\n')\n"
KRATOS_UID = "10000"
TEST_BUCKET = "fbx-pilot-test-records-688090942172-us-east-1-an"
PRIMARY_BUCKET = "fbx-pilot-records-primary-688090942172-us-east-1-an"
DIGEST = "sha256:" + "0" * 64
BOUND_S = 120
TEST_HOST_CPU_SHARES = 205
STACK = ROOT / "deploy" / "aws" / "terraform" / "pilot" / "stack.tf"
PHASE_ENV = "/opt/fbx/phase-exchange.env"
WANT_ENV = {
    "certification": {"FBX_ENVIRONMENT": "certification", "FBX_RETENTION_DAYS": "1", "FBX_BACKUP_POSITION": "primary",
                      "FBX_RECORDS_BUCKET": TEST_BUCKET},
    "production": {"FBX_ENVIRONMENT": "production", "FBX_RETENTION_DAYS": "2557", "FBX_BACKUP_POSITION": "verifier",
                   "FBX_RECORDS_BUCKET": PRIMARY_BUCKET},
}
SAFE_BOOK_OPEN_MAX = "190"
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))


def docker(*args, check=True, timeout=600, stdin=None):
    r = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, check=False, input=stdin)
    if check and r.returncode != 0:
        fail(f"docker {args[0]} exited {r.returncode}: {r.stderr.strip()[-800:]}")
    return r


def sh(name, script, check=True, timeout=600):
    r = docker("exec", "-i", name, "bash", "-euo", "pipefail", "-c", script, check=False, timeout=timeout)
    if check and r.returncode != 0:
        fail(f"{name}: {script[:80]!r} exited {r.returncode}: {(r.stdout + r.stderr)[-800:]}")
    return r


def stub_handlers():
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]
    return [{"name": h["name"], "ansible.builtin.debug": {"msg": f"{h['name']} here"}} for h in play.get("handlers", [])]


COMMON_STAND_IN = ("The fbx user owns the secrets", "Directories")


def play_extra(phase):
    return {
        "phase": phase,
        "images": {f"fbx-{s}": f"registry.example.test/fbx-{s}@{DIGEST}" for s in ("exchange", "minio", "chrony", "front", "postgres")},
        "primary_bucket": PRIMARY_BUCKET, "backup_bucket": "fbx-pilot-records-backup-688090942172-us-west-2-an",
        "test_bucket": TEST_BUCKET, "database_backup_bucket": "fbx-pilot-database-backup-688090942172-us-west-2-an", "primary_region": "us-east-1", "backup_region": "us-west-2",
        "aws_account_id": "688090942172", "pilot_domain": "pilot.example.test", "registry": "registry.example.test",
        "invites_file": INVITES, "smtp_file": SMTP, "terms_file": TERMS_LOCAL, "recipients_file": RECIPIENTS,
    }


def flat_tasks():
    ansible = AWS / "ansible"
    play = yaml.safe_load((ansible / "pilot.yml").read_text())[0]
    common = {t.get("name"): t for t in yaml.safe_load((ansible / "pilot-common.yml").read_text())}

    def expand(tasks):
        found = []
        for task in tasks:
            name = task.get("ansible.builtin.import_tasks")
            if name == "pilot-common.yml":
                found += [common[n] for n in COMMON_STAND_IN]
            elif name:
                found += expand(yaml.safe_load((ansible / name).read_text()))
            else:
                found.append(task)
        return found

    tasks = []
    for task in play["tasks"]:
        tasks += expand([task])
        if task.get("ansible.builtin.import_tasks") == "pilot-phase.yml":
            return tasks
    fail("pilot.yml does not import pilot-phase.yml")


def harness_of(tasks, handlers):
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]
    return yaml.safe_dump([{"name": "pilot.yml's tasks up to its phase tasks, on a throwaway Debian 13 host", "hosts": "localhost",
                            "connection": "local", "become": True, "force_handlers": play.get("force_handlers", False),
                            "vars": {"deploy": "/repo/deploy", "aws": "/repo/deploy/aws"}, "tasks": tasks, "handlers": handlers}], sort_keys=False)


def harness(handlers):
    return harness_of(flat_tasks(), handlers)


def run_play(name, playbook, phase, more, drop=()):
    docker("exec", "-i", name, "bash", "-c", "cat > /tmp/pilot-harness.yml", stdin=playbook)
    extra = {k: v for k, v in {**play_extra(phase), **more}.items() if k not in drop}
    r = docker("exec", name, "ansible-playbook", "-vv", "-i", "localhost,", "/tmp/pilot-harness.yml",
               "-e", json.dumps(extra), check=False, timeout=900)
    return r.returncode, r.stdout + r.stderr


def play_tasks(path=None):
    path = path or AWS / "ansible" / "pilot.yml"
    found = []
    items = yaml.safe_load(path.read_text())
    for task in items[0]["tasks"] if path.name == "pilot.yml" else items:
        name = task.get("ansible.builtin.import_tasks")
        found += play_tasks(path.parent / name) if name else [task]
    return found


class Host:
    def __init__(self, run, image, label, docker_up=True):
        self.name = f"{run}-{label}"
        docker("run", "-d", "--name", self.name, "--cpu-shares", str(TEST_HOST_CPU_SHARES), "--label", f"fbx.test-host.root={ROOT}", "-v", f"{ROOT}:/repo:ro", "--privileged", "-v", "/var/lib/docker", image)
        docker("exec", "-i", self.name, "bash", "-c", "cat > /usr/local/bin/systemctl; chmod 755 /usr/local/bin/systemctl", stdin=SYSTEMCTL_SHIM)
        if docker_up:
            sh(self.name, "nohup dockerd > /var/log/dockerd.log 2>&1 &")
            up = sh(self.name, f"for i in $(seq 1 {BOUND_S}); do docker info >/dev/null 2>&1 && exit 0; sleep 1; done; tail -20 /var/log/dockerd.log; exit 1",
                    check=False, timeout=BOUND_S + 30)
            if up.returncode != 0:
                fail(f"dockerd did not start in the Debian host {self.name}: {up.stdout[-600:]}")

    def controller(self, password, invites=True, smtp_mode="0600", recipients=True):
        sh(self.name, f"install -d -m 0700 {CONFIG}")
        if invites:
            sh(self.name, f"printf 'tester-a@example.test\\ntester-b@example.test\\n' > {INVITES}; chmod 0600 {INVITES}")
        if recipients:
            sh(self.name, f"umask 077; printf '# the owner\\n\\n%s\\n' '{AGE_RECIPIENT}' > {RECIPIENTS}; chmod 0600 {RECIPIENTS}")
        docker("exec", "-i", self.name, "bash", "-c", f"umask 077; cat > {SMTP}; chmod {smtp_mode} {SMTP}",
               stdin=f"courier:\n  smtp:\n    connection_uri: smtp://AKIACHECK:{password}@email-smtp.us-east-1.amazonaws.com:587/\n")

    def play(self, phase, drop=(), **more):
        return run_play(self.name, harness(stub_handlers()), phase, more, drop)

    def env(self):
        r = sh(self.name, "cat /opt/fbx/host.env", check=False)
        return dict(line.split("=", 1) for line in r.stdout.splitlines() if "=" in line) if r.returncode == 0 else {}

    def exists(self, path):
        return sh(self.name, f"test -e {path}", check=False).returncode == 0

    def local_terms(self, text):
        docker("exec", "-i", self.name, "bash", "-c", f"umask 077; install -d -m 0700 {CONFIG}; cat > {TERMS_LOCAL}", stdin=text)

    def no_local_terms(self):
        sh(self.name, f"rm -f {TERMS_LOCAL}")

    def held(self):
        return sh(self.name, "find /opt/fbx /etc/systemd/system -xdev -printf '%p %y %m %U %G\\n' | sort; "
                  "find /opt/fbx /etc/systemd/system -xdev -type f -print0 | sort -z | xargs -0 -r sha256sum; docker volume ls -q").stdout

    def stat(self, path):
        return sh(self.name, f"stat -c '%a %U %G' {path}", check=False).stdout.split()

    def imds(self, account=PILOT_ACCOUNT):
        sh(self.name, f"printf '%s\\n' {account} > /run/fbx-test-imds-account")
        if self.exists("/run/fbx-test-imds.started"):
            return
        docker("exec", "-i", self.name, "bash", "-c", "cat > /usr/local/sbin/fbx-test-imds.py", stdin=IMDS_STAND_IN)
        sh(self.name, "ip addr add 169.254.169.254/32 dev lo; nohup /usr/bin/python3 -I /usr/local/sbin/fbx-test-imds.py > /var/log/fbx-test-imds.log 2>&1 &")
        up = sh(self.name, f"for i in $(seq 1 {BOUND_S}); do /usr/bin/python3 -c 'import socket; socket.create_connection((\"169.254.169.254\", 80), 1)' 2>/dev/null && exit 0; sleep 1; done; cat /var/log/fbx-test-imds.log; exit 1",
                check=False, timeout=BOUND_S + 30)
        if up.returncode != 0:
            fail(f"the stand-in instance metadata service did not start in {self.name}: {up.stdout[-400:]}")
        sh(self.name, "touch /run/fbx-test-imds.started")

    def proxy(self):
        if self.exists("/run/fbx-test-proxy.started"):
            return
        docker("exec", "-i", self.name, "bash", "-c", "cat > /usr/local/sbin/fbx-test-proxy.py", stdin=PROXY_STAND_IN)
        sh(self.name, "nohup /usr/bin/python3 -I /usr/local/sbin/fbx-test-proxy.py > /var/log/fbx-test-proxy.log 2>&1 &")
        up = sh(self.name, f"for i in $(seq 1 {BOUND_S}); do /usr/bin/python3 -c 'import socket; socket.create_connection((\"127.0.0.1\", 3128), 1)' 2>/dev/null && exit 0; sleep 1; done; cat /var/log/fbx-test-proxy.log; exit 1",
                check=False, timeout=BOUND_S + 30)
        if up.returncode != 0:
            fail(f"the stand-in proxy did not start in {self.name}: {up.stdout[-400:]}")
        sh(self.name, "touch /run/fbx-test-proxy.started")

    def wipe(self, account=PILOT_ACCOUNT, proxy=False):
        docker("exec", "-i", self.name, "bash", "-c", "cat > /usr/local/bin/systemctl; chmod 755 /usr/local/bin/systemctl", stdin=SYSTEMCTL_SHIM)
        self.imds(account)
        prefix = ""
        if proxy:
            self.proxy()
            prefix = "env http_proxy=http://127.0.0.1:3128 HTTP_PROXY=http://127.0.0.1:3128 no_proxy= NO_PROXY= "
        r = sh(self.name, prefix + "/repo/deploy/aws/pilot-wipe.sh", check=False)
        return r.returncode, r.stdout + r.stderr


def refuses(run, image):
    password = secrets.token_hex(20)
    problems = []
    a = Host(run, image, "no-invites")
    a.controller(password, invites=False)
    rc, out = a.play("certification")
    if rc == 0 or "the invite list" not in out or "is missing" not in out:
        problems.append(f"with no invite file the play exited {rc} without saying the invite list is missing: {out[-600:]}")
    if a.exists(TARGET):
        problems.append("with no invite file the play still copied the SMTP file")
    b = Host(run, image, "wide-secret")
    b.controller(password, smtp_mode="0644")
    rc, out = b.play("certification")
    if rc == 0 or "the SMTP file" not in out or "readable by group or others" not in out:
        problems.append(f"with a 0644 SMTP file the play exited {rc} without saying it is readable by others: {out[-600:]}")
    if b.exists(TARGET):
        problems.append("with a 0644 SMTP file the play still copied it")
    if password in out:
        problems.append("the refusing play printed the SMTP password")
    c = Host(run, image, "no-recipients")
    c.controller(password, recipients=False)
    before = sh(c.name, MANIFEST).stdout
    rc, out = c.play("certification")
    if rc == 0 or "age recipients file" not in out or "age1" not in out:
        problems.append(f"with no age recipients file the play exited {rc} without saying the recipients file is missing: {out[-600:]}")
    if sh(c.name, MANIFEST).stdout != before:
        problems.append("with no age recipients file the play changed the host before it refused")
    check("3.1", "play_refuses_without_the_invite_file_the_age_recipients_or_with_a_wide_secret", problems)


def certification_host(run, image):
    password = secrets.token_hex(20)
    host = Host(run, image, "certification")
    host.controller(password)
    rc, out = host.play("certification")
    first = (rc, out)
    names = {"3.2": "play_copies_the_smtp_file_0400_to_kratos_and_prints_it_nowhere"}
    if rc != 0:
        check("3.2", names["3.2"], [f"the certification play exited {rc}: {out[-800:]}"])
        return host, first
    problems = []
    stat = sh(host.name, f"stat -c '%a %u' {TARGET}", check=False).stdout.split()
    if stat != ["400", KRATOS_UID]:
        problems.append(f"{TARGET} is mode and owner {stat}, not 400 and Kratos's uid {KRATOS_UID}")
    if sh(host.name, f"cmp -s {SMTP} {TARGET}", check=False).returncode != 0:
        problems.append(f"{TARGET} does not hold the build machine's file")
    if password in out:
        problems.append("the play's output holds the SMTP password")
    found = sh(host.name, f"grep -rlF -- {password} /opt /etc /root /tmp /var /home /run /srv 2>/dev/null || true").stdout.split()
    extra = sorted(set(found) - {TARGET, SMTP})
    if extra:
        problems.append(f"the SMTP password is also in {extra}")
    rc, out = host.play("certification")
    if rc != 0 or "changed=0" not in out:
        problems.append(f"a second certification play exited {rc} and was not changed=0")
    if password in out:
        problems.append("the second play's output holds the SMTP password")
    check("3.2", names["3.2"], problems)
    return host, first


def production_refuses_certification(cert, prod_host):
    problems = []
    if cert is None:
        problems.append("no certification host was made")
    else:
        before = cert.env()
        rc, out = cert.play("production")
        if rc == 0 or "certification host" not in out:
            problems.append(f"a production play on a certification host exited {rc} without naming the certification host: {out[-600:]}")
        if cert.env() != before:
            problems.append("the refused production play changed host.env")
        marker = sh(cert.name, "stat -c '%a %U' /opt/fbx/phase && cat /opt/fbx/phase", check=False).stdout.split()
        if marker != ["644", "root", "certification"]:
            problems.append(f"/opt/fbx/phase is {marker}, not 644 root certification")
    rc, out = prod_host.play("certification")
    if rc == 0 or "production host" not in out:
        problems.append(f"a certification play on a production host exited {rc} without naming the production host: {out[-600:]}")
    if prod_host.env().get("FBX_ENVIRONMENT") != "production":
        problems.append("the refused certification play changed the production host's host.env")
    check("3.4", "production_play_refuses_a_certification_host_and_the_reverse", problems)


def host_env_per_phase(hosts):
    problems = []
    for phase, (host, first) in hosts.items():
        rc, out = first
        if rc != 0:
            problems.append(f"the {phase} play exited {rc}: {out[-400:]}")
            continue
        env = host.env()
        for key, want in WANT_ENV[phase].items():
            if env.get(key) != want:
                problems.append(f"{phase}: host.env {key}={env.get(key)}, not {want}")
        if env.get("FBX_PAGE_ORIGIN") != "https://pilot.example.test":
            problems.append(f"{phase}: host.env FBX_PAGE_ORIGIN={env.get('FBX_PAGE_ORIGIN')}")
        if env.get("FBX_INVITES_DIR") != "/opt/fbx/invites":
            problems.append(f"{phase}: host.env FBX_INVITES_DIR={env.get('FBX_INVITES_DIR')}")
        problems += phase_exchange_env(host, phase, env)
    check("3.5", "host_env_holds_1_day_in_certification_and_2557_in_production", problems)


def book_limit(cert, prod):
    problems = []
    for phase, host in (("certification", cert), ("production", prod)):
        env = host.env()
        if env.get("FBX_BOOK_OPEN_MAX") != SAFE_BOOK_OPEN_MAX:
            problems.append(f"{phase}: a play with no book_open_max wrote FBX_BOOK_OPEN_MAX={env.get('FBX_BOOK_OPEN_MAX')}, not {SAFE_BOOK_OPEN_MAX}")
        if "FBX_ACCOUNT_OPEN_MAX" in env:
            problems.append(f"{phase}: a play with no account_open_max wrote FBX_ACCOUNT_OPEN_MAX={env['FBX_ACCOUNT_OPEN_MAX']}")
    rc, out = cert.play("certification", book_open_max="500", account_open_max="20")
    env = cert.env()
    if rc != 0 or env.get("FBX_BOOK_OPEN_MAX") != "500" or env.get("FBX_ACCOUNT_OPEN_MAX") != "20":
        problems.append(f"book_open_max=500 account_open_max=20 exited {rc} and wrote {env.get('FBX_BOOK_OPEN_MAX')} and {env.get('FBX_ACCOUNT_OPEN_MAX')}: {out[-300:]}")
    rc, out = cert.play("certification")
    env = cert.env()
    if rc != 0 or env.get("FBX_BOOK_OPEN_MAX") != SAFE_BOOK_OPEN_MAX or "FBX_ACCOUNT_OPEN_MAX" in env:
        problems.append(f"the next play with neither put back {env.get('FBX_BOOK_OPEN_MAX')} and {env.get('FBX_ACCOUNT_OPEN_MAX')}, not {SAFE_BOOK_OPEN_MAX} and none: {out[-300:]}")
    check("3.5b", "host_env_holds_book_open_max_190_unless_the_play_names_another", problems)


def compressed_snapshots(cert, prod):
    problems = []
    for phase, host in (("certification", cert), ("production", prod)):
        if "FBX_COMPRESSED_SNAPSHOTS" in host.env():
            problems.append(f"{phase}: a play with no compressed_snapshots wrote FBX_COMPRESSED_SNAPSHOTS={host.env()['FBX_COMPRESSED_SNAPSHOTS']}")
    rc, out = cert.play("certification", compressed_snapshots="true")
    env = cert.env()
    if rc != 0 or env.get("FBX_COMPRESSED_SNAPSHOTS") != "true":
        problems.append(f"compressed_snapshots=true exited {rc} and wrote FBX_COMPRESSED_SNAPSHOTS={env.get('FBX_COMPRESSED_SNAPSHOTS')}, not true: {out[-300:]}")
    rc, out = cert.play("certification", compressed_snapshots="yes")
    env = cert.env()
    if rc == 0 or "compressed_snapshots must be true or false" not in out or env.get("FBX_COMPRESSED_SNAPSHOTS") != "true":
        problems.append(f"compressed_snapshots=yes should be refused before host.env changes: {rc} {env.get('FBX_COMPRESSED_SNAPSHOTS')} {out[-300:]}")
    rc, out = cert.play("certification", compressed_snapshots="false")
    env = cert.env()
    if rc != 0 or "FBX_COMPRESSED_SNAPSHOTS" in env:
        problems.append(f"compressed_snapshots=false exited {rc} and left FBX_COMPRESSED_SNAPSHOTS={env.get('FBX_COMPRESSED_SNAPSHOTS')}: {out[-300:]}")
    rc, out = cert.play("certification", compressed_snapshots="true")
    rc2, out2 = cert.play("certification")
    env = cert.env()
    if rc != 0 or rc2 != 0 or "FBX_COMPRESSED_SNAPSHOTS" in env:
        problems.append(f"the next play without compressed_snapshots exited {rc2} and left FBX_COMPRESSED_SNAPSHOTS={env.get('FBX_COMPRESSED_SNAPSHOTS')}: {(out + out2)[-300:]}")
    check("3.5c", "host_env_holds_compressed_snapshots_only_while_the_play_sets_it_true", problems)


def pruned_snapshots(cert, prod):
    problems = []
    for phase, host in (("certification", cert), ("production", prod)):
        if "FBX_PRUNED_SNAPSHOTS" in host.env():
            problems.append(f"{phase}: a play with no pruned_snapshots wrote FBX_PRUNED_SNAPSHOTS={host.env()['FBX_PRUNED_SNAPSHOTS']}")
    rc, out = cert.play("certification", pruned_snapshots="true")
    env = cert.env()
    if rc != 0 or env.get("FBX_PRUNED_SNAPSHOTS") != "true":
        problems.append(f"pruned_snapshots=true exited {rc} and wrote FBX_PRUNED_SNAPSHOTS={env.get('FBX_PRUNED_SNAPSHOTS')}, not true: {out[-300:]}")
    rc, out = cert.play("certification", pruned_snapshots="yes")
    env = cert.env()
    if rc == 0 or "pruned_snapshots must be true or false" not in out or env.get("FBX_PRUNED_SNAPSHOTS") != "true":
        problems.append(f"pruned_snapshots=yes should be refused before host.env changes: {rc} {env.get('FBX_PRUNED_SNAPSHOTS')} {out[-300:]}")
    rc, out = cert.play("certification", pruned_snapshots="false")
    env = cert.env()
    if rc != 0 or "FBX_PRUNED_SNAPSHOTS" in env:
        problems.append(f"pruned_snapshots=false exited {rc} and left FBX_PRUNED_SNAPSHOTS={env.get('FBX_PRUNED_SNAPSHOTS')}: {out[-300:]}")
    rc, out = cert.play("certification", pruned_snapshots="true")
    rc2, out2 = cert.play("certification")
    env = cert.env()
    if rc != 0 or rc2 != 0 or "FBX_PRUNED_SNAPSHOTS" in env:
        problems.append(f"the next play without pruned_snapshots exited {rc2} and left FBX_PRUNED_SNAPSHOTS={env.get('FBX_PRUNED_SNAPSHOTS')}: {(out + out2)[-300:]}")
    check("3.5d", "host_env_holds_pruned_snapshots_only_while_the_play_sets_it_true", problems)


def format3_switch(cert, prod):
    problems = []
    for phase, host in (("certification", cert), ("production", prod)):
        if "FBX_FORMAT3_SWITCH" in host.env():
            problems.append(f"{phase}: a play with no format3_switch wrote FBX_FORMAT3_SWITCH={host.env()['FBX_FORMAT3_SWITCH']}")
    rc, out = cert.play("certification", format3_switch="true")
    env = cert.env()
    if rc != 0 or env.get("FBX_FORMAT3_SWITCH") != "true":
        problems.append(f"format3_switch=true exited {rc} and wrote FBX_FORMAT3_SWITCH={env.get('FBX_FORMAT3_SWITCH')}, not true: {out[-300:]}")
    rc, out = cert.play("certification", format3_switch="yes")
    env = cert.env()
    if rc == 0 or "format3_switch must be true or false" not in out or env.get("FBX_FORMAT3_SWITCH") != "true":
        problems.append(f"format3_switch=yes should be refused before host.env changes: {rc} {env.get('FBX_FORMAT3_SWITCH')} {out[-300:]}")
    rc, out = cert.play("certification", format3_switch="false")
    env = cert.env()
    if rc != 0 or "FBX_FORMAT3_SWITCH" in env:
        problems.append(f"format3_switch=false exited {rc} and left FBX_FORMAT3_SWITCH={env.get('FBX_FORMAT3_SWITCH')}: {out[-300:]}")
    rc, out = cert.play("certification", format3_switch="true")
    rc2, out2 = cert.play("certification")
    env = cert.env()
    if rc != 0 or rc2 != 0 or "FBX_FORMAT3_SWITCH" in env:
        problems.append(f"the next play without format3_switch exited {rc2} and left FBX_FORMAT3_SWITCH={env.get('FBX_FORMAT3_SWITCH')}: {(out + out2)[-300:]}")
    check("3.5e", "host_env_holds_format3_switch_only_while_the_play_sets_it_true", problems)


def format2_step(cert, prod):
    problems = []
    for phase, host in (("certification", cert), ("production", prod)):
        if "FBX_FORMAT2_STEP" in host.env():
            problems.append(f"{phase}: a play with no format2_step wrote FBX_FORMAT2_STEP={host.env()['FBX_FORMAT2_STEP']}")
    rc, out = cert.play("certification", format2_step="true")
    env = cert.env()
    if rc != 0 or env.get("FBX_FORMAT2_STEP") != "true":
        problems.append(f"format2_step=true exited {rc} and wrote FBX_FORMAT2_STEP={env.get('FBX_FORMAT2_STEP')}, not true: {out[-300:]}")
    rc, out = cert.play("certification", format2_step="yes")
    env = cert.env()
    if rc == 0 or "format2_step must be true or false" not in out or env.get("FBX_FORMAT2_STEP") != "true":
        problems.append(f"format2_step=yes should be refused before host.env changes: {rc} {env.get('FBX_FORMAT2_STEP')} {out[-300:]}")
    rc, out = cert.play("certification", format2_step="false")
    env = cert.env()
    if rc != 0 or "FBX_FORMAT2_STEP" in env:
        problems.append(f"format2_step=false exited {rc} and left FBX_FORMAT2_STEP={env.get('FBX_FORMAT2_STEP')}: {out[-300:]}")
    rc, out = cert.play("certification", format2_step="true")
    rc2, out2 = cert.play("certification")
    env = cert.env()
    if rc != 0 or rc2 != 0 or "FBX_FORMAT2_STEP" in env:
        problems.append(f"the next play without format2_step exited {rc2} and left FBX_FORMAT2_STEP={env.get('FBX_FORMAT2_STEP')}: {(out + out2)[-300:]}")
    check("3.5f", "host_env_holds_format2_step_only_while_the_play_sets_it_true", problems)


def phase_exchange_env(host, phase, env):
    found = re.findall(r"(?m)^  test_expiry_days += ([0-9]+)$", STACK.read_text())
    if len(found) != 1:
        return [f"{STACK} holds no single test_expiry_days, the test bucket's lifecycle expiry"]
    if env.get("FBX_PHASE_ENV") != PHASE_ENV:
        return [f"{phase}: host.env FBX_PHASE_ENV={env.get('FBX_PHASE_ENV')}, not {PHASE_ENV}"]
    r = sh(host.name, f"stat -c '%a %U' {PHASE_ENV} && cat {PHASE_ENV}", check=False)
    if r.returncode != 0:
        return [f"{phase}: the play wrote no {PHASE_ENV}"]
    mode, _, body = r.stdout.partition("\n")
    want = f"FBX_ARCHIVE_EXPIRY_DAYS={found[0]}\n" if phase == "certification" else ""
    problems = []
    if mode.split() != ["644", "root"]:
        problems.append(f"{phase}: {PHASE_ENV} is {mode}, not 644 root")
    if body != want:
        problems.append(f"{phase}: {PHASE_ENV} holds {body!r}, not {want!r}")
    return problems


def invite_replace(cert):
    script = r"""
dir=/opt/fbx/invites
replace=/opt/fbx/deploy/pilot-invites-replace.sh
test -x "$replace" || { echo "no $replace"; exit 1; }
seq -f 'tester-%g@example.test' 1 2000 > /tmp/list-a
seq -f 'tester-%g@example.test' 1 4000 > /tmp/list-b
ha=$(sha256sum < /tmp/list-a | cut -c1-64)
hb=$(sha256sum < /tmp/list-b | cut -c1-64)
cp /tmp/list-a "$dir/invites.new"
"$replace" "$dir" >/dev/null
rm -f /tmp/stop /tmp/bad /tmp/reads
( while [ ! -e /tmp/stop ]; do
    h=$(sha256sum < "$dir/invites" | cut -c1-64)
    echo r >> /tmp/reads
    [ "$h" = "$ha" ] || [ "$h" = "$hb" ] || echo "$h $(wc -l < "$dir/invites")" >> /tmp/bad
  done ) &
reader=$!
for i in $(seq 1 100); do
  if [ $((i % 2)) = 0 ]; then cp /tmp/list-a "$dir/invites.new"; else cp /tmp/list-b "$dir/invites.new"; fi
  "$replace" "$dir" >/dev/null
done
touch /tmp/stop
wait "$reader"
echo "reads $(wc -l < /tmp/reads) bad $(wc -l < /tmp/bad 2>/dev/null || echo 0)"
cmp -s /tmp/list-a "$dir/invites" && echo "last a"
stat -c 'mode %a owner %U:%G' "$dir/invites"
"""
    problems = []
    if cert is None:
        problems.append("no certification host was made")
    else:
        r = sh(cert.name, script, check=False, timeout=900)
        words = r.stdout.split()
        if r.returncode != 0 or "reads" not in words:
            problems.append(f"the replacement loop did not run: {(r.stdout + r.stderr)[-400:]}")
        else:
            reads, bad = int(words[words.index("reads") + 1]), int(words[words.index("bad") + 1])
            if reads < 100:
                problems.append(f"the reader read only {reads} times during 100 replacements")
            if bad:
                problems.append(f"{bad} of {reads} reads saw a list that was neither whole list")
            if "last a" not in r.stdout:
                problems.append("after 100 replacements the list is not the last one written")
            if "mode 640 owner root:fbx" not in r.stdout:
                problems.append(f"the list is not mode 640 root:fbx: {r.stdout[-200:]}")
    check("3.3", "invite_replace_never_shows_a_longer_or_partial_list", problems)


def build_exchange(run):
    env = {**os.environ, "FBX_TAG": run, "FBX_ENVIRONMENT": "local", "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid())}
    r = subprocess.run(["docker", "compose", "-p", run, "-f", str(DEPLOY / "compose.yaml"), "build", "-q", "install"],
                       env=env, capture_output=True, text=True, timeout=3600, check=False)
    if r.returncode != 0:
        fail(f"the exchange image did not build: {r.stderr[-1500:]}")
    return f"fbx-exchange:{run}"


def production_refuses_keys(run, exchange_image):
    problems = []
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        deploy, secrets_dir, invites = tmp / "deploy", tmp / "state" / "secrets", tmp / "invites"
        deploy.mkdir()
        invites.mkdir()
        (tmp / "docker").mkdir()
        made = subprocess.run([str(DEPLOY / "make-secrets.sh"), str(secrets_dir)], capture_output=True, text=True,
                              timeout=120, check=False)
        if made.returncode != 0:
            fail(f"make-secrets.sh exited {made.returncode}")
        for dest, src in pilot_compose.shipped().items():
            if src.is_file():
                shutil.copy(src, deploy / dest)
        answers = {}
        for phase in ("production", "certification"):
            m, error = pilot_compose.model(deploy, pilot_compose.host_env(secrets_dir, invites, phase))
            if error is not None:
                problems.append(f"{phase}: the eight files do not merge: {error}")
                continue
            env = dict(m["services"]["exchange"]["environment"])
            env["FBX_KEYS_URL"] = "postgres://fbx_keys:none@keys-unreachable.invalid:5432/identity"
            env_file = tmp / f"{phase}.env"
            env_file.write_text("".join(f"{k}={v}\n" for k, v in env.items()))
            r = docker("run", "--rm", "--network", "none", "--env-file", str(env_file), exchange_image, "key", "create",
                       "--account", "new", "--scope", "read", check=False, timeout=120)
            answers[phase] = (r.returncode, r.stdout + r.stderr)
    refused = "key is refused in production"
    if "production" in answers:
        rc, out = answers["production"]
        if rc == 0 or refused not in out:
            problems.append(f"under the production model key create exited {rc} without {refused!r}: {out[-300:]}")
        if "keys-unreachable.invalid" in out:
            problems.append("under the production model key create tried the key store before refusing")
    if "certification" in answers:
        rc, out = answers["certification"]
        if refused in out:
            problems.append("under the certification model key create was refused as production")
    check("3.6", "production_stack_has_no_faucet_and_refuses_key_create", problems)


def pilot_play_makes_no_state_before_the_phase_tasks():
    tasks = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]["tasks"]
    before = []
    for task in tasks:
        if task.get("ansible.builtin.import_tasks") == "pilot-phase.yml":
            return [f"pilot.yml makes state before the phase marker: {t['name']}" for t in before
                    if "make-secrets" in json.dumps(t) or "/opt/fbx/state" in json.dumps(t)]
        before.append(task)
    return ["pilot.yml does not import pilot-phase.yml"]


def unmarked_host_fails_closed(run, image):
    problems = pilot_play_makes_no_state_before_the_phase_tasks()
    cases = [
        ("unmarked-secrets", True, "install -d -m 0700 /opt/fbx/state/secrets; echo key > /opt/fbx/state/secrets/master_key", "production",
         "has no phase marker but holds state"),
        ("unmarked-volume", True, "docker volume create fbx_postgres >/dev/null", "production", "has no phase marker but holds state"),
        ("docker-down", False, "true", "certification", "Docker did not answer whether the fbx_postgres volume exists"),
    ]
    for label, docker_up, seed, phase, said in cases:
        host = Host(run, image, label, docker_up=docker_up)
        host.controller(secrets.token_hex(20))
        sh(host.name, seed)
        rc, out = host.play(phase)
        if rc == 0 or said not in out:
            problems.append(f"{label}: a {phase} play exited {rc} without saying {said!r}: {out[-600:]}")
        if "holds state" in said and ("wipe it with pilot-wipe.sh" in out or "Marking an unmarked pilot host" not in out):
            problems.append(f"{label}: the refusal still tells the operator to wipe an unmarked host, or does not point to the runbook's marking step: {out[-400:]}")
        if host.exists("/opt/fbx/phase") or host.exists("/opt/fbx/host.env") or host.exists(TARGET):
            problems.append(f"{label}: the refused play wrote the marker, host.env or the SMTP file")
        if label == "unmarked-secrets" and sh(host.name, "cat /opt/fbx/state/secrets/master_key", check=False).stdout.strip() != "key":
            problems.append(f"{label}: the refused play changed the secrets it found")
    host = Host(run, image, "secrets-fail")
    host.controller(secrets.token_hex(20))
    sh(host.name, "install -d /opt/fbx/deploy/make-secrets.sh")
    rc, out = host.play("certification")
    marker = sh(host.name, "cat /opt/fbx/phase", check=False).stdout.strip()
    if rc == 0 or marker != "certification":
        problems.append(f"a certification play that failed making the secrets exited {rc} and left the marker {marker!r}, not certification")
    sh(host.name, "rm -rf /opt/fbx/deploy/make-secrets.sh")
    rc, out = host.play("production")
    if rc == 0 or "certification host" not in out:
        problems.append(f"a production play after the failed certification play exited {rc} without naming the certification host")
    check("3.8", "unmarked_host_with_state_fails_closed_and_the_marker_comes_first", problems)


def wipe_and_restart(run, image):
    problems = []
    host = Host(run, image, "wipe")
    docker("exec", "-i", host.name, "bash", "-c", "cat > /usr/local/bin/systemctl; chmod 755 /usr/local/bin/systemctl", stdin=SYSTEMCTL_SHIM)
    seed = ("docker volume create --label com.docker.compose.project=fbx --label com.docker.compose.volume=postgres fbx_postgres >/dev/null; "
            "docker volume create --label com.docker.compose.project=fbx --label com.docker.compose.volume=exchange-data fbx_exchange-data >/dev/null; "
            "install -d -m 0700 /opt/fbx/state/secrets; echo key > /opt/fbx/state/secrets/master_key")
    sh(host.name, seed)
    sh(host.name, "install -d /opt/fbx; printf 'certification\\n' > /opt/fbx/phase; printf 'FBX_ENVIRONMENT=certification\\n' > /opt/fbx/host.env")
    host.imds()
    sh(host.name, "systemctl restart fbx-pilot")
    for volume in ("fbx_postgres", "fbx_exchange-data"):
        if sh(host.name, f"docker volume inspect {volume}", check=False).returncode != 0:
            problems.append(f"restart removed {volume}")
    if not host.exists("/opt/fbx/state/secrets/master_key"):
        problems.append("restart removed /opt/fbx/state")
    probe = AWS / "pilot-host-state.sh"
    expected = {"/opt/fbx/state": "true", "fbx_postgres": "true", "fbx_exchange-data": "true"}

    def host_state():
        r = docker("exec", "-i", host.name, "sh", "-s", stdin=probe.read_text(), check=False) if probe.is_file() else None
        if r is None or r.returncode != 0:
            problems.append(f"{probe.relative_to(ROOT)} did not run on the test host: {'missing' if r is None else (r.stdout + r.stderr)[-300:]}")
            return {}
        return dict(line.split("=", 1) for line in r.stdout.split() if "=" in line)

    seen = host_state()
    if any(seen.get(name) != value for name, value in expected.items()):
        problems.append(f"before the wipe the rollout's host probe saw {seen}, not {expected}")
    wipe = AWS / "pilot-wipe.sh"
    if not wipe.is_file():
        problems.append(f"{wipe.relative_to(ROOT)} does not exist")
    else:
        r = sh(host.name, "/repo/deploy/aws/pilot-wipe.sh", check=False)
        if r.returncode != 0:
            problems.append(f"pilot-wipe.sh exited {r.returncode}: {(r.stdout + r.stderr)[-400:]}")
        for volume in ("fbx_postgres", "fbx_exchange-data"):
            if sh(host.name, f"docker volume inspect {volume}", check=False).returncode == 0:
                problems.append(f"after the wipe {volume} is still there")
        if host.exists("/opt/fbx/state"):
            problems.append("after the wipe /opt/fbx/state is still there")
        seen = host_state()
        if any(seen.get(name) != "false" for name in expected):
            problems.append(f"after the wipe the rollout's host probe saw {seen}, not all false")
        calls = sh(host.name, "cat /var/log/systemctl.calls", check=False).stdout.splitlines()
        if "stop fbx-pilot" not in calls:
            problems.append(f"the wipe did not stop the unit first: {calls}")
        sh(host.name, seed)
        r = sh(host.name, "/repo/deploy/aws/pilot-wipe.sh && /repo/deploy/aws/pilot-wipe.sh", check=False)
        if r.returncode != 0:
            problems.append(f"a second wipe of an already wiped host exited {r.returncode}: {(r.stdout + r.stderr)[-300:]}")
    check("3.7", "wipe_leaves_neither_volume_nor_secrets_and_restart_keeps_both", problems)


WIPE_VARIANTS = (
    ("both markers missing", "rm /opt/fbx/phase /opt/fbx/host.env", PILOT_ACCOUNT, "missing"),
    ("an empty phase marker", ": > /opt/fbx/phase", PILOT_ACCOUNT, "not certification"),
    ("a phase marker that cannot be read as a file", "rm /opt/fbx/phase; mkdir /opt/fbx/phase", PILOT_ACCOUNT, "not a regular file"),
    ("a dangling phase symlink", "rm /opt/fbx/phase; ln -s /nonexistent/phase /opt/fbx/phase", PILOT_ACCOUNT, "symlink"),
    ("a phase symlink to a certification file", "printf 'certification\\n' > /root/fbx-elsewhere; rm /opt/fbx/phase; ln -s /root/fbx-elsewhere /opt/fbx/phase", PILOT_ACCOUNT, "symlink"),
    ("a wrong-case phase marker", "printf 'Certification\\n' > /opt/fbx/phase", PILOT_ACCOUNT, "not certification"),
    ("host.env missing", "rm /opt/fbx/host.env", PILOT_ACCOUNT, "missing"),
    ("a wrong-case environment", "sed -i 's/^FBX_ENVIRONMENT=.*/FBX_ENVIRONMENT=Certification/' /opt/fbx/host.env", PILOT_ACCOUNT, "not certification"),
    ("two environment lines", "printf 'FBX_ENVIRONMENT=certification\\n' >> /opt/fbx/host.env", PILOT_ACCOUNT, "exactly one"),
    ("another account", ":", "111122223333", "not the pilot"),
    ("no metadata answer", ":", "none", "did not answer"),
)


def wipe_refuses_production(prod, cert):
    problems = []

    def refused(host, label, account, word, proxy=False):
        sh(host.name, ": > /var/log/systemctl.calls")
        before = host.held()
        rc, out = host.wipe(account, proxy)
        if rc == 0 or word not in out:
            problems.append(f"pilot-wipe.sh on {label} exited {rc} without a refusal naming {word!r}: {out[-300:]}")
        if host.held() != before:
            problems.append(f"the refused wipe changed {label}")
        calls = sh(host.name, "cat /var/log/systemctl.calls", check=False).stdout.split()
        if calls:
            problems.append(f"the refused wipe called systemctl on {label}: {calls}")

    refused(prod, "the production play's host", PILOT_ACCOUNT, "production")
    sh(prod.name, "mv /opt/fbx/phase /opt/fbx/phase.held")
    refused(prod, "the production play's host with its phase marker gone", PILOT_ACCOUNT, "production")
    sh(prod.name, "mv /opt/fbx/phase.held /opt/fbx/phase")
    sh(cert.name, "cp -a /opt/fbx/phase /root/fbx-phase.held; cp -a /opt/fbx/host.env /root/fbx-host-env.held")
    for label, setup, account, word in WIPE_VARIANTS:
        sh(cert.name, setup)
        refused(cert, f"the certification play's host with {label}", account, word)
        sh(cert.name, "rm -rf /opt/fbx/phase /opt/fbx/host.env; cp -a /root/fbx-phase.held /opt/fbx/phase; cp -a /root/fbx-host-env.held /opt/fbx/host.env")
        cert.imds()
    refused(cert, "the certification play's host in another account, behind a proxy that claims the pilot's", "111122223333", "not the pilot", proxy=True)
    cert.imds()
    check("3.10", "the_wipe_refuses_any_host_that_does_not_prove_it_is_the_pilots_certification_host", problems)


RESOLVED_DROP_IN = "/etc/systemd/resolved.conf.d/10-fbx.conf"
RESOLVED_WANT = "[Resolve]\nLLMNR=no\nMulticastDNS=no\n"
RESOLVED_HANDLER = {"name": "Restart systemd-resolved", "ansible.builtin.systemd_service": {"name": "systemd-resolved", "state": "restarted"}}
STAND_IN_UNIT = """[Unit]
Description=A stand-in for the fbx pilot's Compose stack
Requires=docker.service
After=docker.service network-online.target

[Service]
ExecStart=/bin/sleep infinity

[Install]
WantedBy=multi-user.target
"""


class SystemdHost:
    def __init__(self, run, image, label):
        self.name = f"{run}-{label}"
        docker("run", "-d", "--name", self.name, "--cpu-shares", str(TEST_HOST_CPU_SHARES), "--label", f"fbx.test-host.root={ROOT}", "-v", f"{ROOT}:/repo:ro", "--privileged", "--cgroupns=private", "--tmpfs", "/run",
               "--tmpfs", "/run/lock", "-v", "/var/lib/docker", "--entrypoint", "/sbin/init", image)
        up = sh(self.name, f"for i in $(seq 1 {BOUND_S}); do s=$(systemctl is-system-running 2>/dev/null || true); "
                "case $s in running|degraded) echo $s; exit 0 ;; esac; sleep 1; done; systemctl list-jobs; exit 1", check=False, timeout=BOUND_S + 30)
        if up.returncode != 0:
            state = docker("inspect", "-f", "{{.State.Status}} exit={{.State.ExitCode}} oom={{.State.OOMKilled}} error={{.State.Error}}", self.name, check=False)
            logs = docker("logs", "--tail", "40", self.name, check=False)
            fail(f"systemd did not come up in the Debian 13 host {self.name}: {(up.stdout + up.stderr)[-800:]}; container {(state.stdout + state.stderr).strip()}; its last lines: {(logs.stdout + logs.stderr)[-1500:]}")

    def invocations(self, *units):
        r = sh(self.name, " && ".join(f"systemctl show -p InvocationID --value {u}" for u in units), check=False)
        return dict(zip(units, r.stdout.split())) if r.returncode == 0 and len(r.stdout.split()) == len(units) else {}

    def listeners(self):
        return sh(self.name, "ss -Htuln '( sport = :5355 or sport = :5353 )'").stdout.strip()

    def play(self, playbook):
        docker("exec", "-i", self.name, "bash", "-c", "cat > /tmp/resolved-play.yml", stdin=playbook)
        r = docker("exec", self.name, "ansible-playbook", "-i", "localhost,", "/tmp/resolved-play.yml", check=False, timeout=900)
        return r.returncode, r.stdout + r.stderr


def resolver_play_wiring():
    ansible = AWS / "ansible"
    problems = []
    common = yaml.safe_load((ansible / "pilot-common.yml").read_text())
    if not any(t.get("ansible.builtin.import_tasks") == "pilot-resolved.yml" for t in common):
        problems.append("pilot-common.yml does not import pilot-resolved.yml")
    tasks_file = ansible / "pilot-resolved.yml"
    if not tasks_file.is_file():
        return problems + ["deploy/aws/ansible/pilot-resolved.yml does not exist"]
    tasks = yaml.safe_load(tasks_file.read_text())
    notified = sorted({n for t in tasks for n in ([t["notify"]] if isinstance(t.get("notify"), str) else t.get("notify") or [])})
    if notified != [RESOLVED_HANDLER["name"]]:
        problems.append(f"pilot-resolved.yml notifies {notified}, not {RESOLVED_HANDLER['name']} alone")
    for playbook in ("pilot.yml", "verifier.yml"):
        handlers = yaml.safe_load((ansible / playbook).read_text())[0].get("handlers", [])
        found = [h for h in handlers if h.get("name") == RESOLVED_HANDLER["name"]]
        if found != [RESOLVED_HANDLER]:
            problems.append(f"{playbook}'s handler {RESOLVED_HANDLER['name']} is {found}, not a restart of systemd-resolved alone")
        if any("listen" in h for h in handlers):
            problems.append(f"{playbook} has a handler that listens on a topic, so one notify could restart more")
    return problems


def resolver_off(run, image):
    number, name = "3.9", "resolver_answers_no_llmnr_or_mdns_and_restarts_nothing_else"
    problems = resolver_play_wiring()
    if not (AWS / "ansible" / "pilot-resolved.yml").is_file():
        check(number, name, problems)
        return
    handlers = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]["handlers"]
    playbook = yaml.safe_dump([{"name": "The resolver tasks of the pilot play, with its own handlers", "hosts": "localhost", "connection": "local",
                                "become": True, "tasks": [{"name": "The resolver answers no LLMNR or mDNS",
                                                           "ansible.builtin.import_tasks": "/repo/deploy/aws/ansible/pilot-resolved.yml"}],
                                "handlers": handlers}], sort_keys=False)
    host = SystemdHost(run, image, "resolver")
    docker("exec", "-i", host.name, "bash", "-c", "cat > /etc/systemd/system/fbx-pilot.service", stdin=STAND_IN_UNIT)
    sh(host.name, "systemctl daemon-reload && systemctl enable --now docker.service fbx-pilot.service systemd-resolved.service")
    units = ("systemd-resolved", "docker", "fbx-pilot")
    if sh(host.name, f"systemctl is-active {' '.join(units)}", check=False).stdout.split() != ["active"] * 3:
        check(number, name, problems + [f"the stand-in's {', '.join(units)} are not all active before the play"])
        return
    if ":5355" not in host.listeners():
        check(number, name, problems + ["before the play nothing listens on 5355 in the stand-in, so it proves nothing"])
        return
    before = host.invocations(*units)
    rc, out = host.play(playbook)
    after = host.invocations(*units)
    if rc != 0:
        problems.append(f"the resolver play exited {rc}: {out[-800:]}")
    got = sh(host.name, f"cat {RESOLVED_DROP_IN}", check=False).stdout
    if got != RESOLVED_WANT:
        problems.append(f"{RESOLVED_DROP_IN} holds {got!r}, not {RESOLVED_WANT!r}")
    mode = sh(host.name, f"stat -c '%a %U %G' {RESOLVED_DROP_IN}", check=False).stdout.split()
    if mode != ["644", "root", "root"]:
        problems.append(f"{RESOLVED_DROP_IN} is {mode}, not 644 root root")
    left = host.listeners()
    if left:
        problems.append(f"after the play something still listens on 5355 or 5353: {left}")
    if not before or not after or before["systemd-resolved"] == after["systemd-resolved"]:
        problems.append(f"systemd-resolved was not restarted: {before} then {after}")
    for unit in ("docker", "fbx-pilot"):
        if not before or not after or before[unit] != after[unit]:
            problems.append(f"the resolver play restarted {unit}: {before.get(unit)} then {after.get(unit)}")
    rc, out = host.play(playbook)
    again = host.invocations(*units)
    if rc != 0 or "changed=0" not in out:
        problems.append(f"a second resolver play exited {rc} and was not changed=0: {out[-400:]}")
    if again != after:
        problems.append(f"a second resolver play restarted a unit: {after} then {again}")
    check(number, name, problems)


def build_play_image(run):
    snapshot = yaml.safe_load((DEPLOY / "compose.yaml").read_text())["x-debian-snapshot"]
    tag = f"{run}-play"
    r = subprocess.run(["docker", "build", "-q", "-t", tag, "--build-arg", f"DEBIAN_SNAPSHOT={snapshot}",
                        "--build-context", f"snapshot={DEPLOY / 'snapshot'}", "--build-context", f"requirements={ROOT / 'check'}",
                        str(ROOT / "check" / "pilot_play")], capture_output=True, text=True, timeout=3600, check=False)
    if r.returncode != 0:
        fail(f"the Debian 13 test host did not build: {r.stderr[-1500:]}")
    return tag


def terms_text():
    return json.dumps({"operators": sorted(secrets.token_hex(32) for _ in range(2)),
                       "rails": [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": None}]}, sort_keys=True) + "\n"


def terms_rule_order():
    names = [t.get("name") for t in play_tasks()]
    if TERMS_RULE not in names:
        return [f"pilot.yml has no task {TERMS_RULE!r}"]
    problems = []
    for later in ("The phase marker, written on the first run", "The secrets, made on the host once"):
        if later not in names or names.index(TERMS_RULE) > names.index(later):
            problems.append(f"{TERMS_RULE!r} does not run before {later!r}, so the refusal could read a master_key this play made")
    return problems


def terms_installed(host, text, problems, label):
    stat = host.stat(TERMS_HOST)
    if stat != ["400", "fbx", "fbx"]:
        problems.append(f"{label}: {TERMS_HOST} is {stat}, not 400 fbx fbx")
    if sh(host.name, f"cmp -s {TERMS_LOCAL} {TERMS_HOST}", check=False).returncode != 0:
        problems.append(f"{label}: {TERMS_HOST} does not hold the build machine's file")
    if host.env().get("FBX_TERMS_COMPOSE") != TERMS_FILES:
        problems.append(f"{label}: host.env FBX_TERMS_COMPOSE is {host.env().get('FBX_TERMS_COMPOSE')!r}, not {TERMS_FILES!r}")


def refused_unchanged(host, said, problems, label):
    before = host.held()
    rc, out = host.play("certification")
    if rc == 0 or said not in out:
        problems.append(f"{label}: the play exited {rc} without saying {said!r}: {out[-600:]}")
    if host.held() != before:
        problems.append(f"{label}: the refused play changed the host")


def terms_cases(run, image, prod):
    l2, l2b, l6 = [], [], terms_rule_order()
    fresh = Host(run, image, "terms-fresh")
    fresh.controller(secrets.token_hex(20))
    text = terms_text()
    fresh.local_terms(text)
    rc, out = fresh.play("certification")
    if rc != 0:
        l6.append(f"a fresh host with a terms file was refused by its first play, exit {rc}: {out[-600:]}")
        l2.append("a fresh host with a terms file was refused")
    else:
        terms_installed(fresh, text, l2, "a fresh host")
        rc, out = fresh.play("certification")
        if rc != 0 or "changed=0" not in out:
            l2b.append(f"a second play on the format-2 host exited {rc} and was not changed=0: {out[-400:]}")
        terms_installed(fresh, text, l2b, "a restarted format-2 host")
        fresh.local_terms(terms_text())
        refused_unchanged(fresh, "differ from the build machine's", l2, "a host whose terms differ")
        fresh.no_local_terms()
        refused_unchanged(fresh, "the build machine does not hold", l2b, "a format-2 host with the build machine's file removed")
        if fresh.stat(TERMS_HOST) != ["400", "fbx", "fbx"] or fresh.env().get("FBX_TERMS_COMPOSE") != TERMS_FILES:
            l2b.append("the refused play on the format-2 host did not keep the host's file and its overlay")
    old = Host(run, image, "terms-format1")
    old.controller(secrets.token_hex(20))
    rc, out = old.play("certification")
    if rc != 0:
        l2b.append(f"a fresh host with no terms file was refused, exit {rc}: {out[-600:]}")
    else:
        for label in ("a fresh format-1 host", "a restarted format-1 host"):
            if old.exists(TERMS_HOST):
                l2b.append(f"{label} holds {TERMS_HOST}")
            if old.env().get("FBX_TERMS_COMPOSE") != "":
                l2b.append(f"{label}: host.env FBX_TERMS_COMPOSE is {old.env().get('FBX_TERMS_COMPOSE')!r}, not empty")
            if label.startswith("a fresh"):
                rc, out = old.play("certification")
                if rc != 0 or "changed=0" not in out:
                    l2b.append(f"a second play on the format-1 host exited {rc} and was not changed=0: {out[-400:]}")
        old.local_terms(text)
        refused_unchanged(old, "this journal was launched without terms: wipe it first", l2, "a format-1 host given terms")
        if old.exists(TERMS_HOST):
            l2.append(f"the refused format-1 host holds {TERMS_HOST}")
        rc, out = old.wipe()
        if rc != 0:
            l2.append(f"pilot-wipe.sh exited {rc}: {out[-400:]}")
        rc, out = old.play("certification")
        if rc != 0:
            l2.append(f"after pilot-wipe.sh the play with terms exited {rc}: {out[-600:]}")
        else:
            terms_installed(old, text, l2, "the wiped host")
    prod.local_terms(text)
    before = prod.held()
    rc, out = prod.play("production")
    if rc == 0 or "test journals only" not in out:
        l2.append(f"a production play with a terms file exited {rc} without saying terms launch test journals only: {out[-400:]}")
    if prod.held() != before:
        l2.append("the refused production play changed the host")
    prod.no_local_terms()
    check("L.2", "the_play_installs_the_terms_and_refuses_a_journal_launched_without_them", l2)
    check("L.6", "the_terms_rule_runs_before_make_secrets", l6)
    return l2b


MAIN_FILES = "-f compose.yaml -f compose.identity.yaml -f compose.invites.yaml -f compose.cert.yaml -f compose.pilot.yaml -f compose.pilot-identity.yaml"
MAIN_UNIT = f"""[Unit]
Description=The fbx pilot's Compose stack
Requires=docker.service
After=docker.service network-online.target chrony.service
Wants=network-online.target

[Service]
Type=oneshot
RemainAfterExit=yes
WorkingDirectory=/opt/fbx/deploy
EnvironmentFile=/opt/fbx/host.env
ExecStart=/usr/bin/docker compose -p fbx {MAIN_FILES} up -d --no-build --remove-orphans
ExecStop=/usr/bin/docker compose -p fbx {MAIN_FILES} down
TimeoutStartSec=900
Restart=on-failure
RestartSec=30

[Install]
WantedBy=multi-user.target
"""
MAIN_CUSTODY_DROP_IN = f"""[Service]
EnvironmentFile=/opt/fbx/custody.env
ExecStart=
ExecStart=/usr/bin/docker compose -p fbx {MAIN_FILES} -f compose.pilot-custody.yaml up -d --no-build --remove-orphans
ExecStop=
ExecStop=/usr/bin/docker compose -p fbx {MAIN_FILES} -f compose.pilot-custody.yaml down
"""
LOOP_DROP_IN = "[Unit]\nStartLimitIntervalSec=0\n\n[Service]\nRestartSec=1\n"
JOURNAL_KEY = "/opt/fbx/state/secrets/master_key"
TERMS_RECORDER = ("#!/usr/bin/python3\nimport json, os, sys\n"
                  f"key = os.path.exists('{JOURNAL_KEY}')\n"
                  "unit = open('/etc/systemd/system/fbx-pilot.service').read() if os.path.exists('/etc/systemd/system/fbx-pilot.service') else ''\n"
                  f"open('/var/log/docker.calls', 'a').write(json.dumps({{'argv': sys.argv[1:], 'terms': os.path.exists('{TERMS_HOST}'), 'key': key, "
                  "'unit_new': '$FBX_TERMS_COMPOSE' in unit}) + '\\n')\n"
                  "sys.exit(1 if sys.argv[1:3] == ['volume', 'inspect'] or (sys.argv[1:2] == ['compose'] and 'up' in sys.argv and not key) else 0)\n")
UPGRADED_RESET = ("systemctl stop fbx-pilot 2>/dev/null || true; systemctl reset-failed fbx-pilot 2>/dev/null || true; "
                  "rm -rf /opt/fbx /etc/systemd/system/fbx-pilot.service.d /var/log/docker.calls; "
                  "install -d /opt/fbx/deploy /etc/systemd/system/fbx-pilot.service.d; printf 'certification\\n' > /opt/fbx/phase; "
                  "printf 'FBX_SECRETS=/opt/fbx/state/secrets\\n' > /opt/fbx/host.env; printf 'FBX_PRIVATE_IP=172.31.33.120\\n' > /opt/fbx/custody.env")
CUTS_FROM = "The phase marker, written on the first run"
CUTS_TO = "Kratos's SMTP file"
UNIT_DONE = "The exchange's settings for this phase alone"
CUT_HOSTS = 4
RESTART_BOUND_S = 30


def calls_of(host):
    r = sh(host.name, "cat /var/log/docker.calls 2>/dev/null || true", check=False)
    return [json.loads(line) for line in r.stdout.split("\n")[:-1] if line]


def ups(calls):
    return [c for c in calls if c.get("argv", [])[:1] == ["compose"] and "up" in c["argv"]]


def upgraded_host(host):
    sh(host.name, UPGRADED_RESET)
    for path, text in (("/etc/systemd/system/fbx-pilot.service", MAIN_UNIT),
                       ("/etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf", MAIN_CUSTODY_DROP_IN),
                       ("/etc/systemd/system/fbx-pilot.service.d/zz-loop.conf", LOOP_DROP_IN)):
        docker("exec", "-i", host.name, "bash", "-c", f"cat > {path}", stdin=text)
    sh(host.name, "systemctl daemon-reload && systemctl enable fbx-pilot >/dev/null 2>&1; systemctl start --no-block fbx-pilot; sleep 3")
    return len(ups(calls_of(host)))


def own_restarts(host):
    state = sh(host.name, "systemctl show -p ActiveState -p SubState --value fbx-pilot", check=False).stdout.split()
    if "activating" not in state and "auto-restart" not in state:
        return calls_of(host), None
    base = len(ups(calls_of(host)))
    for _ in range(RESTART_BOUND_S):
        calls = calls_of(host)
        if len(ups(calls)) >= base + 2:
            return calls, None
        time.sleep(1)
    return calls_of(host), f"systemd held a restart ({state}) but ran fewer than two in {RESTART_BOUND_S} s"


def cut_at(host, tasks, k, last, started):
    problems = []
    label = f"cut after {tasks[k - 1].get('name')!r}"
    looped = upgraded_host(host)
    if looped < 2:
        problems.append(f"{label}: main's unit on the upgraded host restarted itself {looped} times in 3 s, so the cut proves nothing")
    sh(host.name, ": > /var/log/docker.calls")
    rc, out = run_play(host.name, harness_of(tasks[:k], stub_handlers()), "certification", {})
    if rc != 0:
        problems.append(f"{label}: the play up to the cut exited {rc}: {out[-500:]}")
    own, stalled = own_restarts(host)
    if stalled:
        problems.append(f"{label}: {stalled}")
    forced = []
    if started:
        sh(host.name, ": > /var/log/docker.calls; systemctl start fbx-pilot || true", check=False)
        forced = calls_of(host)
    sh(host.name, ": > /var/log/docker.calls; systemctl daemon-reload; systemctl restart fbx-pilot || true", check=False)
    boot = calls_of(host)
    for when, calls in (("by its own restart", own), ("by a start without a daemon-reload", forced),
                        ("after a reboot or the play's restart handler (daemon-reload, then restart)", boot)):
        for call in ups(calls):
            if call["key"] and (TERMS_OVERLAY not in call["argv"] or not call["terms"]):
                problems.append(f"{label}: {when} the stack started a journal without its terms: docker {' '.join(call['argv'])} (terms file there: {call['terms']})")
            elif call["unit_new"] and not last:
                problems.append(f"{label}: {when} the stack started after the play wrote its unit and before the terms were in place: docker {' '.join(call['argv'])}")
    if last and not any(c["key"] and c["terms"] and TERMS_OVERLAY in c["argv"] for c in ups(boot)):
        problems.append(f"{label}: after the whole terms placement a reboot did not start the stack with {TERMS_OVERLAY}, so the guard blocks for good: {boot}")
    return problems


def failed_play_keeps_the_terms(run, image):
    tasks = flat_tasks()
    names = [t.get("name") for t in tasks]
    if CUTS_FROM not in names or CUTS_TO not in names or UNIT_DONE not in names:
        check("L.7", "a_play_cut_at_any_task_never_starts_the_journal_without_its_terms", [f"the play has no task {CUTS_FROM!r}, {UNIT_DONE!r} or {CUTS_TO!r}"])
        return
    cuts = list(range(names.index(CUTS_FROM) + 1, names.index(CUTS_TO) + 1))
    hosts = []
    for i in range(CUT_HOSTS):
        host = SystemdHost(run, image, f"terms-cut-{i}")
        docker("exec", "-i", host.name, "bash", "-c", "cat > /usr/bin/docker; chmod 755 /usr/bin/docker", stdin=TERMS_RECORDER)
        Host.controller(host, secrets.token_hex(20))
        Host.local_terms(host, terms_text())
        hosts.append(host)

    def walk(i):
        found = []
        for k in cuts[i::CUT_HOSTS]:
            found += cut_at(hosts[i], tasks, k, k == cuts[-1], k > names.index(UNIT_DONE))
        return found

    with ThreadPoolExecutor(CUT_HOSTS) as pool:
        problems = [p for found in pool.map(walk, range(CUT_HOSTS)) for p in found]
    check("L.7", "a_play_cut_at_any_task_never_starts_the_journal_without_its_terms", problems)


READ_ONLY = {"ansible.builtin.assert", "ansible.builtin.stat", "ansible.builtin.slurp", "ansible.builtin.find", "ansible.builtin.set_fact"}
TASK_WORDS = {"name", "when", "register", "delegate_to", "become", "quiet", "loop", "vars", "changed_when", "failed_when"}
VOLUME_LIST = ["docker", "volume", "ls", "-q", "--filter", "name=^fbx_postgres$"]
MANIFEST = ("{ find / -xdev \\( -path /proc -o -path /sys -o -path /dev -o -path /run -o -path /tmp -o -path /var/log -o -path /var/cache "
            "-o -path /var/lib/docker -o -path /var/lib/containerd -o -path /root/.ansible -o -path /repo -o -name __pycache__ \\) -prune "
            "-o -type d -printf '%p d %m %U %G\\n' -o -printf '%p %y %m %U %G %s %T@\\n'; } | sort; "
            "find /etc /opt /root /usr/local /var/lib -xdev \\( -path /var/lib/docker -o -path /var/lib/containerd -o -path /root/.ansible "
            "-o -name __pycache__ \\) -prune -o -type f -print0 2>/dev/null | sort -z | xargs -0 -r sha256sum; docker volume ls -q 2>/dev/null || true")


def first_import_reads_only():
    problems = []
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]["tasks"]
    first = play[0].get("ansible.builtin.import_tasks") if play else None
    if first is None or first == "pilot-common.yml" or not (AWS / "ansible" / first).is_file():
        return [f"pilot.yml's first task is {play[0] if play else None}, not the import of its own read-only file"]
    own = yaml.safe_load((AWS / "ansible" / first).read_text())
    if TERMS_RULE not in [t.get("name") for t in own]:
        problems.append(f"pilot.yml's first import {first} does not hold {TERMS_RULE!r}")
    for task in own:
        modules = [k for k in task if k not in TASK_WORDS]
        listing = len(modules) == 1 and modules[0] == "ansible.builtin.command" and (task[modules[0]] or {}).get("argv") == VOLUME_LIST \
            and task.get("changed_when") is False
        reader = len(modules) == 1 and modules[0] == "ansible.builtin.command" and task.get("changed_when") is False \
            and ((task[modules[0]] or {}).get("argv") or [None, None])[0] == "python3" \
            and str(((task[modules[0]] or {}).get("argv") or [None, None])[1]).endswith("/age-recipients.py")
        if not listing and not reader and (len(modules) != 1 or modules[0] not in READ_ONLY):
            problems.append(f"{first}'s task {task.get('name')!r} uses {modules}, not a read-only module")
    return problems


def refused_fresh_host(run, image):
    problems = first_import_reads_only()
    host = Host(run, image, "refusals")
    host.controller(secrets.token_hex(20))
    bad_custody = {"custody_listeners": {"private_ip": "10.0.0.1", "custody_leaf_keys": "a" * 64, "operator_leaf_keys": "b" * 64}}
    cases = [
        ("terms in production", f"umask 077; printf '%s' '{terms_text().strip()}' > {TERMS_LOCAL}", f"rm -f {TERMS_LOCAL}",
         "production", (), {}, "test journals only"),
        ("no invite file", f"rm -f {INVITES}", f"printf 'tester-a@example.test\\n' > {INVITES}; chmod 0600 {INVITES}",
         "certification", (), {}, "the invite list"),
        ("no age recipients file", f"rm -f {RECIPIENTS}", f"umask 077; printf '%s\\n' '{AGE_RECIPIENT}' > {RECIPIENTS}; chmod 0600 {RECIPIENTS}",
         "certification", (), {}, "age1"),
        ("a recipients file with no age1 line", f"umask 077; printf 'owner@example.test\\n' > {RECIPIENTS}; chmod 0600 {RECIPIENTS}",
         f"umask 077; printf '# the owner\\n\\n%s\\n' '{AGE_RECIPIENT}' > {RECIPIENTS}; chmod 0600 {RECIPIENTS}", "certification", (), {}, "age1"),
        ("a bare age1 line", f"umask 077; printf 'age1\\n' > {RECIPIENTS}; chmod 0600 {RECIPIENTS}",
         f"umask 077; printf '# the owner\\n\\n%s\\n' '{AGE_RECIPIENT}' > {RECIPIENTS}; chmod 0600 {RECIPIENTS}", "certification", (), {}, "age1"),
        ("a malformed line among recipients", f"umask 077; printf '# the owner\\n\\n%s\\nage1\\n' '{AGE_RECIPIENT}' > {RECIPIENTS}; chmod 0600 {RECIPIENTS}",
         f"umask 077; printf '# the owner\\n\\n%s\\n' '{AGE_RECIPIENT}' > {RECIPIENTS}; chmod 0600 {RECIPIENTS}", "certification", (), {}, "age1"),
        ("a group-writable recipients file", f"chmod 0664 {RECIPIENTS}", f"chmod 0600 {RECIPIENTS}", "certification", (), {}, "group or world writable"),
        ("a 0644 SMTP file", f"chmod 0644 {SMTP}", f"chmod 0600 {SMTP}", "certification", (), {}, "readable by group or others"),
        ("no pilot_domain", "true", "true", "certification", ("pilot_domain",), {}, "the play needs"),
        ("an unknown phase", "true", "true", "staging", (), {}, "phase must be certification or production"),
        ("malformed custody_listeners", "true", "true", "certification", (), bad_custody, "custody_listeners needs"),
        ("a production host", "install -d /opt/fbx; printf 'production\\n' > /opt/fbx/phase", "rm -rf /opt/fbx", "certification", (), {},
         "this is a production host"),
        ("an unmarked host with secrets", "install -d -m 0700 /opt/fbx/state/secrets; echo key > /opt/fbx/state/secrets/master_key",
         "rm -rf /opt/fbx", "production", (), {}, "has no phase marker but holds state"),
        ("Docker down", "kill $(cat /var/run/docker.pid); for i in $(seq 1 30); do docker info >/dev/null 2>&1 || exit 0; sleep 1; done; exit 1",
         "true", "certification", (), {}, "Docker did not answer"),
    ]
    for label, seed, undo, phase, drop, more, said in cases:
        sh(host.name, seed)
        before = sh(host.name, MANIFEST).stdout
        rc, out = host.play(phase, drop=drop, **more)
        after = sh(host.name, MANIFEST).stdout
        if rc == 0 or said not in out:
            problems.append(f"{label}: the play exited {rc} without saying {said!r}: {out[-400:]}")
        if after != before:
            changed = sorted(set(after.splitlines()) ^ set(before.splitlines()))
            problems.append(f"{label}: the refused play changed the host: {changed[:6]}")
        sh(host.name, undo)
    check("L.8", "a_refused_play_changes_nothing_on_the_host", problems)


STAGED = "/opt/fbx/state/launch-terms.json"
SECRETS_TASK = "The secrets, made on the host once"
PENDING = "/opt/fbx/terms-pending"


def replaced_terms_mid_play(run, image):
    problems = []
    tasks = flat_tasks()
    names = [t.get("name") for t in tasks]
    if TERMS_RULE not in names or SECRETS_TASK not in names:
        check("L.10", "a_terms_file_replaced_mid_play_is_refused_and_never_reaches_the_host", [f"the play has no task {TERMS_RULE!r} or {SECRETS_TASK!r}"])
        return
    host = Host(run, image, "terms-replaced")
    host.controller(secrets.token_hex(20))
    points = (("after the terms rule", names.index(TERMS_RULE) + 1, "failed to validate"),
              ("just before make-secrets.sh", names.index(SECRETS_TASK), "changed during the play"),
              ("just after make-secrets.sh", names.index(SECRETS_TASK) + 1, "changed during the play"))
    for label, at, said in points:
        text, other = terms_text(), terms_text()
        sh(host.name, "rm -rf /opt/fbx")
        host.local_terms(text)
        docker("exec", "-i", host.name, "bash", "-c", "cat > /tmp/checked-terms.json", stdin=text)
        inject = {"name": "The operator replaces the build machine's terms mid-play",
                  "ansible.builtin.copy": {"content": other, "dest": TERMS_LOCAL, "mode": "0600"}, "delegate_to": "localhost", "become": False}
        rc, out = run_play(host.name, harness_of(tasks[:at] + [inject] + tasks[at:], stub_handlers()), "certification", {})
        if rc == 0 or said not in out:
            problems.append(f"{label}: the play exited {rc} without {said!r} although the build machine's terms changed after the rule checked them: {out[-400:]}")
        mark = json.loads(other)["operators"][0]
        held = sh(host.name, f"grep -rlF -- {mark} /opt 2>/dev/null || true").stdout.split()
        if held:
            problems.append(f"{label}: the replaced terms reached the host in {held}")
        for path in (STAGED, TERMS_HOST):
            if host.exists(path) and sh(host.name, f"cmp -s /tmp/checked-terms.json {path}", check=False).returncode != 0:
                problems.append(f"{label}: {path} is not the terms the rule checked")
        if not host.exists(PENDING):
            problems.append(f"{label}: after the refusal no {PENDING} keeps the stack from starting")
    text, other = terms_text(), terms_text()
    sh(host.name, "rm -rf /opt/fbx")
    host.local_terms(text)
    docker("exec", "-i", host.name, "bash", "-c", "cat > /tmp/checked-terms.json", stdin=text)
    rc, out = host.play("certification")
    if rc != 0:
        problems.append(f"a journal host: the first play exited {rc}: {out[-400:]}")
    else:
        inject = {"name": "The operator replaces the build machine's terms mid-play",
                  "ansible.builtin.copy": {"content": other, "dest": TERMS_LOCAL, "mode": "0600"}, "delegate_to": "localhost", "become": False}
        at = names.index(TERMS_RULE) + 1
        rc, out = run_play(host.name, harness_of(tasks[:at] + [inject] + tasks[at:], stub_handlers()), "certification", {})
        if rc != 0:
            problems.append(f"a journal host: a play whose source changed after the rule exited {rc} part way, after changing the host: {out[-400:]}")
        if sh(host.name, f"cmp -s /tmp/checked-terms.json {TERMS_HOST}", check=False).returncode != 0:
            problems.append(f"a journal host: {TERMS_HOST} is not the journal's checked terms")
        if sh(host.name, f"grep -rlF -- {json.loads(other)['operators'][0]} /opt 2>/dev/null || true").stdout.split():
            problems.append("a journal host: the replaced terms reached the host")
        rc, out = host.play("certification")
        if rc == 0 or "differ from the build machine's" not in out:
            problems.append(f"a journal host: the next play exited {rc} without refusing the changed terms: {out[-400:]}")
    check("L.10", "a_terms_file_replaced_mid_play_is_refused_and_never_reaches_the_host", problems)


CRASHING_SECRETS = "#!/usr/bin/env bash\n/repo/deploy/make-secrets.sh \"$@\" || exit\nexit 1\n"


def interrupted_first_play(run, image):
    problems = []
    host = Host(run, image, "terms-interrupted")
    host.controller(secrets.token_hex(20))
    text = terms_text()
    host.local_terms(text)
    docker("exec", "-i", host.name, "bash", "-c", "install -d /tmp/crash-deploy; cat > /tmp/crash-deploy/make-secrets.sh; chmod 755 /tmp/crash-deploy/make-secrets.sh",
           stdin=CRASHING_SECRETS)
    rc, out = host.play("certification", deploy="/tmp/crash-deploy")
    if rc == 0 or not host.exists("/opt/fbx/state/secrets/master_key"):
        problems.append(f"the first play with a make-secrets.sh that stops just after the secrets exited {rc} or made no master_key: {out[-600:]}")
    rc, out = host.play("certification")
    if rc != 0:
        problems.append(f"the rerun after the interrupted first play exited {rc}: {out[-600:]}")
    else:
        terms_installed(host, text, problems, "the rerun host")
    if host.exists("/opt/fbx/state/launch-terms.json"):
        problems.append("the rerun left a staged copy of the terms in /opt/fbx/state")
    check("L.9", "an_interrupted_first_play_reruns_with_its_terms", problems)


LEFTOVER_CALLS = [["ps", "-aq", "--filter", "label=com.docker.compose.project=fbx"],
                  ["network", "ls", "-q", "--filter", "label=com.docker.compose.project=fbx"]]


def unit_calls(host):
    r = sh(host.name, "cat /var/log/docker.calls 2>/dev/null; rm -f /var/log/docker.calls", check=False)
    return [json.loads(line) for line in r.stdout.splitlines() if line]


def compose_of(deploy, env, files):
    args = ["docker", "compose", "-p", "fbx"]
    for name in files:
        args += ["-f", name]
    r = subprocess.run([*args, "config", "--format", "json"], cwd=deploy, env=env, capture_output=True, text=True, timeout=120, check=False)
    return (json.loads(r.stdout), None) if r.returncode == 0 else (None, r.stderr.strip()[-600:])


def terms_mounts(model):
    exchange = model["services"]["exchange"]
    return (exchange.get("environment") or {}).get("FBX_LAUNCH_TERMS"), [v for v in exchange.get("volumes") or [] if v.get("target") == TERMS_TARGET]


def bind_mount(mount):
    out = dict(mount)
    bind = dict(out.get("bind") or {})
    if bind.get("create_host_path") is not True:
        bind.pop("create_host_path", None)
    if bind:
        out["bind"] = bind
    else:
        out.pop("bind", None)
    return out


def unit_follows_host_env(run, image, problems):
    custody = [t for t in play_tasks() if t.get("name") == "The custody overlay in the stack's unit"]
    if len(custody) != 1:
        problems.append("pilot.yml has no single task \"The custody overlay in the stack's unit\"")
        return {}
    drop_in = jinja2.Template(custody[0]["ansible.builtin.copy"]["content"], undefined=jinja2.StrictUndefined).render(**(custody[0].get("vars") or {}))
    host = SystemdHost(run, image, "terms-unit")
    sh(host.name, "install -d /opt/fbx/deploy /etc/systemd/system/fbx-pilot.service.d")
    docker("exec", "-i", host.name, "bash", "-c", "cat > /usr/bin/docker; chmod 755 /usr/bin/docker", stdin=DOCKER_RECORDER)
    docker("exec", "-i", host.name, "bash", "-c", "cat > /etc/systemd/system/fbx-pilot.service", stdin=(AWS / "fbx-pilot.service").read_text())
    sh(host.name, "printf 'FBX_PRIVATE_IP=172.31.33.120\\n' > /opt/fbx/custody.env")
    calls = {}
    for label, line, with_custody in (("no terms", "FBX_TERMS_COMPOSE=", False), ("terms", f"FBX_TERMS_COMPOSE={TERMS_FILES}", False),
                                      ("custody and terms", f"FBX_TERMS_COMPOSE={TERMS_FILES}", True)):
        sh(host.name, f"printf '%s\\n' '{line}' > /opt/fbx/host.env")
        if with_custody:
            docker("exec", "-i", host.name, "bash", "-c", "cat > /etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf", stdin=drop_in)
        sh(host.name, "systemctl daemon-reload && systemctl restart fbx-pilot && systemctl stop fbx-pilot", check=False)
        calls[label] = unit_calls(host)
    want_base = [w for name in pilot_compose.ORDER for w in ("-f", name)]
    custody_files = ["-f", "compose.pilot-custody.yaml"]
    terms_words = TERMS_FILES.split()
    for label, files in (("no terms", want_base), ("terms", want_base + terms_words), ("custody and terms", want_base + custody_files + terms_words)):
        want = [*LEFTOVER_CALLS, ["compose", "-p", "fbx", *files, "up", "-d", "--no-build", "--remove-orphans"], ["compose", "-p", "fbx", *files, "down"]]
        if calls.get(label) != want:
            problems.append(f"with {label} the real unit ran docker {calls.get(label)}, not {want}: a start must first clear the networks a failed up left, only when no container of the project exists (issue #380)")
    return {label: [u[i + 1] for i, w in enumerate(u) if w == "-f"] for label, c in calls.items() for u in [next((x for x in c if x[:1] == ["compose"]), [])] if c}


def terms_follow_the_hosts_file(run, image, play_problems):
    problems = list(play_problems)
    lists = unit_follows_host_env(run, image, problems)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        deploy, secrets_dir, invites = tmp / "deploy", tmp / "state" / "secrets", tmp / "invites"
        deploy.mkdir()
        invites.mkdir()
        (tmp / "docker").mkdir()
        made = subprocess.run([str(DEPLOY / "make-secrets.sh"), str(secrets_dir)], capture_output=True, text=True, timeout=120, check=False)
        if made.returncode != 0:
            fail(f"make-secrets.sh exited {made.returncode}")
        (secrets_dir / "launch-terms.json").write_text(terms_text())
        for dest, src in pilot_compose.shipped().items():
            if src.is_file():
                shutil.copy(src, deploy / dest)
        if TERMS_OVERLAY not in pilot_compose.shipped():
            problems.append(f"pilot.yml does not ship {TERMS_OVERLAY}")
        env = {**pilot_compose.host_env(secrets_dir, invites, "certification"), "FBX_PRIVATE_IP": "172.31.33.120",
               "FBX_CUSTODY_LEAF_KEYS": "a" * 64, "FBX_OPERATOR_LEAF_KEYS": "b" * 64}
        for label, files in lists.items():
            model, error = compose_of(deploy, env, files)
            if model is None:
                problems.append(f"with {label} the unit's files do not merge: {error}")
                continue
            setting, mounted = terms_mounts(model)
            if label == "no terms":
                if setting is not None or mounted:
                    problems.append(f"with no terms the exchange still gets FBX_LAUNCH_TERMS {setting!r} or the mount {mounted}")
                continue
            want = [{"type": "bind", "source": str(secrets_dir / "launch-terms.json"), "target": TERMS_TARGET, "read_only": True,
                     "bind": {"create_host_path": False}}]
            if setting != TERMS_TARGET or [bind_mount(m) for m in mounted] != [bind_mount(m) for m in want]:
                problems.append(f"with {label} the exchange gets FBX_LAUNCH_TERMS {setting!r} and {mounted}, not {TERMS_TARGET} and {want}")
        stand_in = tmp / "stand-in.yaml"
        stand_in.write_text(yaml.safe_dump({"services": {"exchange": {"image": f"{run}-play", "network_mode": "none",
                                                                      "entrypoint": ["test", "-f", TERMS_TARGET]}}}))
        empty = tmp / "empty-secrets"
        empty.mkdir()
        project = f"{run}-terms"
        if (AWS / TERMS_OVERLAY).is_file():
            shutil.copy(AWS / TERMS_OVERLAY, tmp / TERMS_OVERLAY)
            for label, folder, ok in (("a missing terms file", empty, False), ("the terms file", secrets_dir, True)):
                r = subprocess.run(["docker", "compose", "-p", project, "-f", str(stand_in), "-f", str(tmp / TERMS_OVERLAY), "up", "--no-build",
                                    "--abort-on-container-exit", "--exit-code-from", "exchange"], cwd=tmp, env={**os.environ, "FBX_SECRETS": str(folder)},
                                   capture_output=True, text=True, timeout=BOUND_S, check=False)
                subprocess.run(["docker", "compose", "-p", project, "-f", str(stand_in), "down", "-v"], cwd=tmp, capture_output=True, timeout=BOUND_S, check=False)
                if ok and r.returncode != 0:
                    problems.append(f"with {label} the overlay's start exited {r.returncode}: {(r.stdout + r.stderr)[-400:]}")
                if not ok and (r.returncode == 0 or "bind source path does not exist" not in r.stdout + r.stderr):
                    problems.append(f"with {label} the overlay's start exited {r.returncode} without Docker's 'bind source path does not exist': {(r.stdout + r.stderr)[-400:]}")
                if not ok and (folder / "launch-terms.json").exists():
                    problems.append(f"with {label} the start made {folder / 'launch-terms.json'}")
        else:
            problems.append(f"deploy/aws/{TERMS_OVERLAY} does not exist")
    check("L.2b", "the_terms_overlay_follows_the_hosts_file", problems)


def main():
    for tool in ("docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    images = []
    try:
        image = build_play_image(run)
        images.append(image)
        refuses(run, image)
        cert, cert_first = certification_host(run, image)
        prod = Host(run, image, "production")
        prod.controller(secrets.token_hex(20))
        prod_first = prod.play("production")
        host_env_per_phase({"certification": (cert, cert_first), "production": (prod, prod_first)})
        book_limit(cert, prod)
        compressed_snapshots(cert, prod)
        pruned_snapshots(cert, prod)
        format3_switch(cert, prod)
        format2_step(cert, prod)
        wipe_refuses_production(prod, cert)
        production_refuses_certification(cert, prod)
        invite_replace(cert)
        unmarked_host_fails_closed(run, image)
        wipe_and_restart(run, image)
        resolver_off(run, image)
        terms_follow_the_hosts_file(run, image, terms_cases(run, image, prod))
        failed_play_keeps_the_terms(run, image)
        refused_fresh_host(run, image)
        interrupted_first_play(run, image)
        replaced_terms_mid_play(run, image)
        exchange = build_exchange(run)
        images.append(exchange)
        production_refuses_keys(run, exchange)
    finally:
        names = docker("ps", "-aq", "--filter", f"name=^{run}-", check=False).stdout.split()
        if names:
            docker("rm", "-f", "-v", *names, check=False, timeout=300)
        for image in images:
            docker("image", "rm", image, check=False)
    failed = 0
    for number, name, problems in sorted(results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed or len(results) != 22:
        sys.exit(1)


if __name__ == "__main__":
    main()
