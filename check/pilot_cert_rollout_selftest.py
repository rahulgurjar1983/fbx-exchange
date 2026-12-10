import base64
import importlib.util
import json
import os
import re
import secrets
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_cert_play as host_play

ROOT = Path(__file__).resolve().parent.parent
CERT = ROOT / "deploy" / "pilot-cert"
ANSIBLE = ROOT / "deploy" / "aws" / "ansible"
SCRIPT = CERT / "rollout.sh"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
DIGEST = "sha256:" + "a" * 64
LONG = 300000
LAUNCH = "1d2c3b4a" * 8
TLS = "/etc/fbx-custody/tls"
XTLS = "/opt/fbx/state/secrets/tls"
VICTIM = "/etc/fbx-victim"
VICTIM_UNIT = "fbx-victim.service"
PLANTED_FILES = {"/etc/chrony/chrony.conf": ("0640", "root", "adm"), "/opt/fbx/deploy/compose.pilot-custody.yaml": ("0644", "root", "root"),
                 "/etc/systemd/system/fbx-custody-health.timer": ("0644", "root", "root"),
                 "/etc/systemd/system/amazon-cloudwatch-agent.service": ("0644", "root", "root"), VICTIM: ("0644", "root", "root")}
PLANTED_SECRETS = {f"{TLS}/client.key": ("0600", "root", "root"), f"{XTLS}/internal.key": ("0400", "root", "root")}
UNITS = ["fbx-node-measure-testnet4.timer", "bitcoind-testnet4.service", "srv-bitcoin\\x2dtestnet4.mount", "chrony.service", "amazon-cloudwatch-agent.service",
         "fbx-pilot.service", "fbx-custody-health.timer", "fbx-custody-passphrase.timer", "fbx-custody.service", VICTIM_UNIT]
PATHS = ["/etc/chrony/chrony.conf", "/etc/ssh/sshd_config.d/10-fbx.conf", "/etc/systemd/system/srv-bitcoin\\x2dtestnet4.mount",
         "/etc/systemd/system/bitcoind-testnet4.service", "/etc/systemd/system/fbx-node-measure-testnet4.service",
         "/etc/systemd/system/fbx-node-measure-testnet4.timer", "/opt/fbx/verify.py", "/opt/fbx/bitcoin_install.py", "/usr/local/lib/fbx/node_measure.py",
         "/usr/local/lib/fbx/testnet4-wallet.sh", "/opt/aws/amazon-cloudwatch-agent/etc/fbx-node.json", f"{TLS}/client.key", f"{TLS}/client.pem",
         f"{TLS}/server-ca.pem", f"{XTLS}/internal.key", f"{XTLS}/internal.pem", f"{XTLS}/custody-ca.pem", f"{XTLS}/operator-ca.pem", "/opt/fbx/custody.env",
         "/etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf", "/opt/fbx/deploy/compose.pilot-custody.yaml", "/etc/fbx-custody/service.env",
         "/etc/systemd/system/fbx-custody.service", "/etc/systemd/system/fbx-custody-health.service", "/etc/systemd/system/fbx-custody-health.timer",
         "/etc/systemd/system/fbx-custody-passphrase.service", "/etc/systemd/system/fbx-custody-passphrase.timer", "/usr/local/lib/fbx/custody-passphrase",
         "/usr/local/lib/fbx/custody-health", "/opt/aws/amazon-cloudwatch-agent/etc/fbx-custody.json", "/etc/systemd/system/fbx-pilot.service", VICTIM]
KEPT = ["/srv/bitcoin-testnet4/fbx-wallet-evidence.json", "/srv/bitcoin-testnet4/backup/descriptors.age"]
SLEEPER = "[Unit]\nDescription={name}\n[Service]\nExecStart=/bin/sleep infinity\n[Install]\nWantedBy=multi-user.target\n"
TICKER = "[Unit]\nDescription={name}\n[Timer]\nOnCalendar=hourly\n[Install]\nWantedBy=timers.target\n"
FAKE_DOCKER = "#!/bin/sh\necho \"docker $*\" >> /var/log/fbx-test-docker.log\n"
DOCKER_UNIT = "[Unit]\nDescription=the test host's docker stand-in\n[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/bin/true\n[Install]\nWantedBy=multi-user.target\n"
PILOT_INVENTORY = "[pilot]\nlocalhost ansible_connection=local ansible_python_interpreter=/usr/bin/python3\n[verifier]\n"
FAKE_SSH = r"""#!/usr/bin/env bash
target=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o | -i) shift 2 ;;
    *) target="$1"; shift; break ;;
  esac
done
printf 'ssh %s %s\n' "$target" "$*" >> "$FAKE/log"
case "$target" in ubuntu@i-0123456789abcdef0 | admin@192.0.2.10) ;; *) echo "fake ssh: no host $target" >&2; exit 255 ;; esac
[ "${1:-}" = sudo ] && [ "${2:-}" = -n ] || { echo "fake ssh: the rollout runs host commands with sudo -n, not $*" >&2; exit 255; }
exec docker exec -i "$FAKE_HOST" bash -c "$*"
"""
FAKE_AWS = r"""#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE/log"
case "$*" in
  "sts get-caller-identity --query Account --output text") cat "$FAKE/account" ;;
  *) echo "fake aws: unexpected $*" >&2; exit 2 ;;
esac
"""
SYNC_SHIM = r"""#!/usr/bin/env bash
lines=""
for a in "$@"; do if [ -f "$a" ]; then lines="$lines $(wc -l < "$a")"; fi; done
printf 'sync %s lines%s\n' "$*" "$lines" >> "$FAKE/log"
exec /usr/bin/sync "$@"
"""
ON_HOST = 'docker exec -i "$FAKE_HOST" bash -euo pipefail -s'
STUBS = {
    "deploy/pilot-cert/tf.sh": r"""#!/usr/bin/env bash
printf 'tf.sh %s\n' "$*" >> "$FAKE/log"
case "$*" in
  "output -raw region") echo us-east-1 ;;
  "output -raw cert_custody_instance_id") cat "$FAKE/instance" ;;
  "plan" | "apply") ;;
  *) echo "tf stub: unexpected $*" >&2; exit 2 ;;
esac
""",
    "deploy/aws/pilot-tf.sh": r"""#!/usr/bin/env bash
printf 'pilot-tf.sh %s\n' "$*" >> "$FAKE/log"
case "$*" in
  "output -raw exchange_public_ip") echo 192.0.2.10 ;;
  *) echo "pilot-tf stub: unexpected $*" >&2; exit 2 ;;
esac
""",
    "deploy/pilot-cert/play.sh": r"""#!/usr/bin/env bash
printf 'play.sh %s\n' "$*" >> "$FAKE/log"
if [ "${2:-}" = custody ]; then
  if [ -e "$FAKE/crash-custody-play" ]; then kill -KILL 0; fi
  ON_HOST <<'HOST'
chown nobody:nogroup /etc/fbx-custody/tls/client.key
chmod 0400 /etc/fbx-custody/tls/client.key
chmod 0444 /etc/fbx-custody/tls/client.pem /etc/fbx-custody/tls/server-ca.pem
echo FBX_CUSTODY_RAIL=BTC/bitcoin-testnet4 > /etc/fbx-custody/service.env
printf '[Unit]\nDescription=fbx-custody\n[Service]\nExecStart=/bin/sleep infinity\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/fbx-custody.service
for u in fbx-custody-health fbx-custody-passphrase; do
  printf '[Unit]\nDescription=%s\n[Service]\nType=oneshot\nExecStart=/bin/true\n' "$u" > "/etc/systemd/system/$u.service"
  printf '[Unit]\nDescription=%s every minute\n[Timer]\nOnCalendar=minutely\n[Install]\nWantedBy=timers.target\n' "$u" > "/etc/systemd/system/$u.timer"
done
install -m 0755 /dev/null /usr/local/lib/fbx/custody-passphrase
install -m 0755 /dev/null /usr/local/lib/fbx/custody-health
install -d /opt/aws/amazon-cloudwatch-agent/etc
echo '{"logs":{}}' > /opt/aws/amazon-cloudwatch-agent/etc/fbx-custody.json
systemctl daemon-reload
systemctl enable --now fbx-custody.service fbx-custody-health.timer fbx-custody-passphrase.timer
HOST
  exit
fi
ON_HOST <<'HOST'
echo "server 169.254.169.123 prefer iburst, the play's" > /etc/chrony/chrony.conf
printf '[Unit]\nDescription=bitcoind-testnet4\n[Service]\nExecStart=/bin/sleep infinity\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/bitcoind-testnet4.service
HOST
if [ -e "$FAKE/fail-node-play" ]; then echo "the node play failed half way" >&2; exit 1; fi
ON_HOST <<'HOST'
printf '[Unit]\nDescription=measure\n[Service]\nType=oneshot\nExecStart=/bin/true\n' > /etc/systemd/system/fbx-node-measure-testnet4.service
printf '[Unit]\nDescription=measure\n[Timer]\nOnCalendar=hourly\n[Install]\nWantedBy=timers.target\n' > /etc/systemd/system/fbx-node-measure-testnet4.timer
install -d -m 0755 /usr/local/lib/fbx /srv/bitcoin-testnet4/backup
cat > /usr/local/lib/fbx/testnet4-wallet.sh <<'WALLET'
#!/usr/bin/env bash
set -eu
echo '{"wallet":"fbx-pilot-testnet4","birth_height":7,"descriptor_checksums":["abcdefgh"]}' > /srv/bitcoin-testnet4/fbx-wallet-evidence.json
echo 'age-encryption.org/v1 the stub backup' > /srv/bitcoin-testnet4/backup/descriptors.age
WALLET
chmod 0755 /usr/local/lib/fbx/testnet4-wallet.sh
systemctl daemon-reload
systemctl disable --now amazon-cloudwatch-agent.service
systemctl enable --now bitcoind-testnet4.service fbx-node-measure-testnet4.timer
HOST
""",
    "deploy/aws/pilot-play.sh": r"""#!/usr/bin/env bash
printf 'pilot-play.sh %s domain=%s phase=%s\n' "$*" "${FBX_PILOT_DOMAIN:-}" "${FBX_PILOT_PHASE:-}" >> "$FAKE/log"
play=pilot-site.yml
custody=""
operator=""
for a in "$@"; do
  case "$a" in
    overlay=custody) play=pilot-custody-overlay.yml ;;
    custody_leaf_keys=*) custody="${a#*=}" ;;
    operator_leaf_keys=*) operator="${a#*=}" ;;
  esac
done
docker exec "$FAKE_HOST" ansible-playbook -i /etc/fbx-test/pilot-inventory "/repo/deploy/aws/ansible/$play" \
  -e "{\"custody_listeners\":{\"private_ip\":\"172.31.33.120\",\"custody_leaf_keys\":\"$custody\",\"operator_leaf_keys\":\"$operator\"}}" >> "$FAKE/play.out" 2>&1
""",
    "deploy/pilot-cert/testnet4-wallet.sh": r"""#!/usr/bin/env bash
printf 'testnet4-wallet.sh %s\n' "$*" >> "$FAKE/log"
[ "$1" = restore ] || exit 2
echo '{"stage":"restore-verified","wallet":"fbx-pilot-testnet4"}' > "$5"
""",
}
FAKE_CURL = "#!/bin/sh\nprintf '{\"launch\":\"%s\"}\\n200' " + LAUNCH + "\n"
WRITES = {"ansible.builtin.copy": ("file", "dest"), "ansible.builtin.template": ("file", "dest"), "ansible.builtin.file": ("file", "path"),
          "ansible.builtin.systemd_service": ("unit", "name"), "ansible.builtin.systemd": ("unit", "name"), "ansible.builtin.service": ("unit", "name")}
READS = {"ansible.builtin.assert", "ansible.builtin.stat", "ansible.builtin.fail", "ansible.builtin.meta", "ansible.builtin.debug"}
KEYWORDS = {"name", "when", "notify", "loop", "vars", "register", "changed_when", "failed_when", "tags", "become", "no_log", "listen", "check_mode",
            "environment", "delegate_to", "loop_control", "args", "until", "retries", "delay", "become_user"}
PLAY_READS = READS | {"ansible.builtin.uri", "ansible.builtin.slurp", "ansible.builtin.getent", "ansible.builtin.find", "ansible.builtin.service_facts"}
COMMAND_WRITES = {
    "The data volume, opened once, is the volume by its serial and holds nothing, and the device that descriptor holds is formatted": [["filesystem", "the data volume"]],
    "Bitcoin Core is installed only from a release with three good pinned signatures": [["tree", "/usr/local/bin/bitcoin*"]],
    "The AWS CLI is installed for the custody unit and the wallet script": [["tree", "/usr/local/lib/fbx/aws-cli"]],
    "Apply the sshd settings": [["unit", "ssh.service"]],
    "Load the CloudWatch agent's configuration": [["tree", "/opt/aws/amazon-cloudwatch-agent/etc/amazon-cloudwatch-agent.d"]],
    "The image is pulled by digest from ECR, the login kept in a throwaway directory": [["image", "the custody image, by digest"]],
    "The CloudWatch agent takes the custody configuration": [["tree", "/opt/aws/amazon-cloudwatch-agent/etc/amazon-cloudwatch-agent.d"]],
}
results = []


def check(number, name, scenario, *args):
    try:
        problems = scenario(*args)
    except SystemExit as e:
        problems = [f"stopped: {e}"]
    results.append((number, name, problems))


class Rig:
    def __init__(self, tmp, host):
        self.tmp, self.host = tmp, host
        self.fake, self.config, self.bin, self.repo = tmp / "fake", tmp / "config", tmp / "bin", tmp / "repo"
        for d in (self.fake, self.config, self.bin, self.repo / "deploy" / "pilot-cert" / "evidence", self.repo / "deploy" / "aws"):
            d.mkdir(parents=True)
        for name in ("rollout.sh", "rollout-host.py", "cert-ca.sh"):
            if (CERT / name).is_file():
                shutil.copy(CERT / name, self.repo / "deploy" / "pilot-cert" / name)
        for rel, text in STUBS.items():
            (self.repo / rel).write_text(text.replace("ON_HOST", ON_HOST))
            (self.repo / rel).chmod(0o755)
        (self.bin / "ssh").write_text(FAKE_SSH)
        (self.bin / "aws").write_text(FAKE_AWS)
        (self.bin / "sync").write_text(SYNC_SHIM)
        for tool in ("session-manager-plugin", "age", "bitcoind", "bitcoin-cli"):
            (self.bin / tool).write_text(f"#!/bin/sh\necho \"{tool} must not run in this rig: $*\" >&2\nexit 99\n")
        for f in self.bin.iterdir():
            f.chmod(0o755)
        (self.fake / "account").write_text("688090942172\n")
        (self.fake / "instance").write_text(host_play.INSTANCE + "\n")
        (self.config / "pilot-cert-age.pub").write_text("age1" + "q" * 58 + "\n")
        (self.config / "pilot-cert.tfvars").write_text("wallet_birth_height = 7\n")

    def log(self):
        p = self.fake / "log"
        return p.read_text() if p.exists() else ""

    def run(self, *args):
        (self.fake / "log").write_text("")
        env = {"PATH": f"{self.bin}:{os.environ['PATH']}", "HOME": str(self.tmp), "FAKE": str(self.fake), "FAKE_HOST": self.host.name,
               "FBX_PILOT_CONFIG": str(self.config), "AWS_PROFILE": "fbx-pilot", "LANG": "C.UTF-8"}
        r = subprocess.run(["bash", str(self.repo / "deploy" / "pilot-cert" / "rollout.sh"), *args], env=env, capture_output=True, text=True,
                           timeout=900, check=False, start_new_session=True)
        return r.returncode, r.stdout, r.stderr

    def journal(self, rollout):
        return self.config / f"pilot-cert-rollout-{rollout}.jsonl"

    def record(self, rollout):
        p = self.journal(rollout)
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []


def plant(host):
    host.sh("install -d -m 0755 /dev/disk/by-id /etc/fbx-custody /etc/fbx-custody/tls /opt/fbx/deploy /opt/fbx/state /opt/fbx/state/secrets /opt/fbx/state/secrets/tls "
            "/usr/local/lib/fbx /etc/systemd/system/fbx-pilot.service.d /etc/fbx-test")
    host.sh("cat > /usr/local/bin/curl && chmod 0755 /usr/local/bin/curl", stdin=FAKE_CURL)
    host.sh("cat > /usr/bin/docker && chmod 0755 /usr/bin/docker", stdin=FAKE_DOCKER)
    host.sh("cat > /etc/systemd/system/docker.service", stdin=DOCKER_UNIT)
    host.sh("cat > /etc/fbx-test/pilot-inventory", stdin=PILOT_INVENTORY)
    host.sh("install -m 0600 /dev/null /opt/fbx/host.env")
    secret_text = {}
    for path, (mode, owner, group) in {**PLANTED_FILES, **PLANTED_SECRETS}.items():
        if path.endswith(".key"):
            text = f"-----BEGIN PRIVATE KEY-----\n{secrets.token_hex(24)}\n-----END PRIVATE KEY-----\n"
            secret_text[path] = text
        elif path.endswith(".timer"):
            text = TICKER.format(name="the operator's own health timer")
        elif path.endswith(".service"):
            text = SLEEPER.format(name="the operator's own agent")
        else:
            text = f"# {path} as the operator left it, {secrets.token_hex(8)}\n"
        host.sh(f"install -m {mode} -o {owner} -g {group} /dev/stdin '{path}'", stdin=text)
    host.sh("cat > /etc/systemd/system/fbx-pilot.service", stdin=(ROOT / "deploy" / "aws" / "fbx-pilot.service").read_text())
    host.sh(f"cat > /etc/systemd/system/{VICTIM_UNIT}", stdin=SLEEPER.format(name="another actor's service"))
    host.sh(f"systemctl daemon-reload && systemctl enable --now docker.service fbx-pilot.service amazon-cloudwatch-agent.service {VICTIM_UNIT}")
    return secret_text


def state(host):
    script = r"""
for p in "$@"; do
  if [ -L "$p" ]; then printf '%s\tsymlink\n' "$p"; elif [ -e "$p" ]; then printf '%s\t%s\t%s\n' "$p" "$(stat -c '%a %U %G' "$p")" "$(sha256sum "$p" | cut -d' ' -f1)"; else printf '%s\tabsent\n' "$p"; fi
done
"""
    files = host.sh("bash -s -- " + " ".join(f"'{p}'" for p in PATHS) + " <<'S'\n" + script + "S\n").stdout
    units = []
    for u in UNITS:
        r = host.sh(f"systemctl show -p LoadState,UnitFileState,ActiveState --value '{u}'", check=False).stdout.split()
        units.append(f"{u}\t{' '.join(r)}")
    return files.splitlines() + units


def differences(before, after):
    return [f"{a} (before: {b})" for a, b in zip(after, before) if a != b]


def line_of(state_lines, path):
    return next((s for s in state_lines if s.startswith(path + "\t")), "")


def backups(host, rollout):
    return host.sh(f"find /root/fbx-rollout/{rollout} 2>/dev/null || true").stdout.split()


def full_rollout(rig, secret_text, before):
    problems = []
    (rig.fake / "fail-node-play").touch()
    rc, _, err = rig.run("cert1", "W4", COMMIT)
    if rc == 0:
        problems.append("W4 exited 0 although the node play failed half way")
    (rig.fake / "fail-node-play").unlink()
    for args in (("W4", COMMIT), ("W5",), ("W6", COMMIT), ("W7",), ("W8",), ("W9",), ("W10", COMMIT, DIGEST)):
        rc, out, err = rig.run("cert1", *args)
        if rc != 0:
            play = (rig.fake / "play.out").read_text()[-600:] if (rig.fake / "play.out").exists() else ""
            problems.append(f"{args[0]} exited {rc}: {(out + err)[-700:]} {play}")
            return problems
        if args[0] == "W10":
            problems += synced_before_write(rig, "cert1", "W10", "play.sh")
    lines = rig.record("cert1")
    priors = [(l["step"], l["host"]) for l in lines if l["event"] == "prior"]
    if priors != [("W4", "cert"), ("W5", "cert"), ("W5", "exchange"), ("W6", "exchange"), ("W10", "cert")]:
        problems.append(f"the prior state lines are {priors}, not one per step and host, taken once (the W4 rerun must keep the first run's)")
    made = [(l["step"], l["host"]) for l in lines if l["event"] == "result"]
    if made != [("W4", "cert"), ("W4", "cert"), ("W5", "cert"), ("W5", "exchange"), ("W6", "exchange"), ("W10", "cert")]:
        problems.append(f"the result lines are {made}, not one per run of each step and host, the failed W4 included")
    w4 = next((l for l in lines if l["event"] == "prior" and l["step"] == "W4"), {"objects": []})
    chrony = next((o for o in w4["objects"] if o["path"] == "/etc/chrony/chrony.conf"), {})
    if chrony.get("sha256") != line_of(before, "/etc/chrony/chrony.conf").split("\t")[-1]:
        problems.append("W4's prior line does not hold chrony.conf as it was before the first, failed W4")
    order = [(l["step"], l["event"]) for l in lines if l["step"] == "W10"]
    if order[:3] != [("W10", "begin"), ("W10", "prior"), ("W10", "intent")] or order[-2:] != [("W10", "result"), ("W10", "end")]:
        problems.append(f"W10's lines are {order}, not begin, prior, intent, then the write, its result and its end")
    path = rig.journal("cert1")
    text = path.read_text()
    if stat.S_IMODE(path.stat().st_mode) != 0o600:
        problems.append("the rollout journal is not 0600")
    made_keys = rig.host.sh(f"cat {TLS}/client.key {XTLS}/internal.key").stdout
    for secret in [*secret_text.values(), made_keys]:
        for line in secret.splitlines():
            if "PRIVATE KEY" not in line and len(line) > 20 and line in text:
                problems.append("the rollout journal holds a private key's text")
    held = rig.host.sh("stat -c '%a %n' /root/fbx-rollout /root/fbx-rollout/cert1 /root/fbx-rollout/cert1/* /root/fbx-rollout/cert1/*/*").stdout.split("\n")
    for line in filter(None, held):
        mode, name = line.split(" ", 1)
        want = "400" if name.count("/") == 5 else "700"
        if mode != want:
            problems.append(f"the secret backup {name} is {mode}, not {want}")
    during = state(rig.host)
    if not differences(before, during):
        problems.append("the plays changed nothing, so the rollback was not tested")
    if line_of(during, "/opt/fbx/custody.env").endswith("absent") or line_of(during, "/etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf").endswith("absent"):
        problems.append("W6's real overlay play wrote no custody.env or drop-in")
    victim = line_of(before, VICTIM)
    rig.host.sh(f"ln -s {VICTIM} {TLS}/client.key.fbx-rollout")
    rig.host.sh("printf '[Unit]\\nRefuseManualStart=yes\\n' > /etc/systemd/system/fbx-pilot.service.d/zz-refuse.conf && systemctl daemon-reload")
    rc, out, err = rig.run("cert1", "rollback")
    said = out + err
    if rc == 0:
        problems.append("the rollback exited 0 with a symlink planted at the client key's temporary name and a stack that refuses its restart")
    if line_of(state(rig.host), VICTIM) != victim:
        problems.append(f"the rollback wrote through the planted symlink {TLS}/client.key.fbx-rollout into {VICTIM}")
    if f"{TLS}/client.key.fbx-rollout" not in said:
        problems.append("the rollback did not name the planted temporary file it refused")
    if "PASS R6" in said or "restart fbx-pilot.service" not in said:
        problems.append(f"R6 claimed the exchange back although fbx-pilot.service's restart was refused, or did not name the failed restart: {said[-500:]}")
    if rig.host.sh(f"test -L {TLS}/client.key.fbx-rollout", check=False).returncode != 0:
        problems.append("the planted symlink is gone; the rollback acted on it")
    rig.host.sh(f"rm {TLS}/client.key.fbx-rollout /etc/systemd/system/fbx-pilot.service.d/zz-refuse.conf && systemctl daemon-reload")
    rig.host.sh(": > /var/log/fbx-test-docker.log")
    rc, out, err = rig.run("cert1", "rollback")
    if rc != 0:
        problems.append(f"the rollback after the operator cleared both exited {rc}: {(out + err)[-900:]}")
    if "restarted fbx-pilot.service" not in out or " up -d " not in rig.host.sh("cat /var/log/fbx-test-docker.log").stdout:
        problems.append("the rerun did not restart fbx-pilot.service, whose restart the first rollback owed")
    after = state(rig.host)
    problems += [f"after the rollback {d}" for d in differences(before, after)]
    for path in KEPT:
        if rig.host.sh(f"test -e {path}", check=False).returncode != 0:
            problems.append(f"the rollback removed {path}, which R7 keeps")
    if not (rig.config / "pilot-cert-backup" / "descriptors.age").is_file() or "kept: the wallet" not in out:
        problems.append("R7 did not keep and report the wallet and the fetched backup")
    left = backups(rig.host, "cert1")
    if left:
        problems.append(f"after a verified rollback the secret backups are still there: {left}")
    rc, out, err = rig.run("cert1", "rollback")
    if rc != 0 or differences(before, state(rig.host)):
        problems.append(f"a second rollback exited {rc} or changed the host: {(out + err)[-400:]}")
    return problems


def synced_before_write(rig, rollout, step, writer):
    log = rig.log().splitlines()
    lines = rig.journal(rollout).read_text().splitlines()
    intent = next((n for n, l in enumerate(lines) if f'"step":"{step}","event":"intent"' in l), None)
    first = next((n for n, l in enumerate(log) if l.startswith(writer + " ")), None)
    if intent is None or first is None:
        return [f"{step} journaled no intent line or never ran {writer}"]
    want = f"sync {rig.journal(rollout)} {rig.config} lines {intent + 1}"
    if want not in log[:first]:
        return [f"{step} ran {writer} before the journal and its folder were synced with its intent line ({want!r} not among {log[:first][-4:]})"]
    return []


def partial_rollout(rig, before):
    problems = []
    (rig.fake / "fail-node-play").touch()
    rc, _, _ = rig.run("cert2", "W4", COMMIT)
    (rig.fake / "fail-node-play").unlink()
    if rc == 0:
        problems.append("the failing W4 exited 0")
    during = state(rig.host)
    if differences(before, during) == []:
        problems.append("the failed W4 changed nothing, so its rollback was not tested")
    path = rig.journal("cert2")
    whole = path.read_text()
    path.write_text(whole + '{"rollout":"cert2","step":"W4","event":"pri')
    rc, out, err = rig.run("cert2", "rollback")
    if rc == 0 or "not a whole record" not in out + err or "wrote nothing" in out + err or differences(during, state(rig.host)):
        problems.append(f"a rollback over a journal whose last line is cut exited {rc}, read it as no prior or changed the host: {(out + err)[-400:]}")
    rc, out, err = rig.run("cert2", "W4", COMMIT)
    if rc == 0 or "not a whole record" not in out + err or "play.sh" in rig.log():
        problems.append(f"W4 over a journal whose last line is cut exited {rc} or ran the play")
    path.write_text(whole)
    rc, out, err = rig.run("cert2", "rollback")
    if rc != 0:
        problems.append(f"the rollback of a half-done W4 exited {rc}: {(out + err)[-600:]}")
    problems += [f"after the rollback of a half-done W4 {d}" for d in differences(before, state(rig.host))]
    if "began and has no end line" in out:
        problems.append("a W4 that ended with a failure was reported as a crash")
    return problems


def never_began(rig, before):
    problems = []
    rc, out, err = rig.run("empty", "rollback")
    if rc != 0 or "ssh " in rig.log() or differences(before, state(rig.host)):
        problems.append(f"a rollback of a rollout that did nothing exited {rc}, reached a host or changed it: {(out + err)[-300:]}")
    for args, said in ((("W1",), "not this script's"), (("W4",), "usage"), (("W10", COMMIT, "sha256:abc"), "usage"), (("W5", "x"), "usage"), (("clean", "x"), "usage")):
        rc, out, err = rig.run("refused", *args)
        if rc != 2 or said not in err or rig.log().strip():
            problems.append(f"rollout.sh {' '.join(args)} exited {rc} or acted, not a refusal (exit 2) naming '{said}'")
    (rig.fake / "account").write_text("361248982964\n")
    rc, _, err = rig.run("other", "W5")
    (rig.fake / "account").write_text("688090942172\n")
    if rc == 0 or "not the pilot's 688090942172" not in err or rig.journal("other").exists():
        problems.append("with another account's credentials W5 went on or wrote a journal")
    (rig.fake / "instance").write_text(host_play.MAINNET_INSTANCE + "\n")
    rc, _, err = rig.run("mainnet", "W4", COMMIT)
    (rig.fake / "instance").write_text(host_play.INSTANCE + "\n")
    if rc == 0 or "mainnet node's instance" not in err or "ssh " in rig.log():
        problems.append("W4 reached a host with the mainnet instance id from the module's output")
    return problems


def crash_then_another_actor(rig, before):
    problems = []
    (rig.fake / "crash-custody-play").touch()
    rc, _, _ = rig.run("cert3", "W10", COMMIT, DIGEST)
    (rig.fake / "crash-custody-play").unlink()
    if rc != -9:
        problems.append(f"the crashed W10 ended {rc}, not killed (-9), so no crash was tested")
    events = [l["event"] for l in rig.record("cert3")]
    if "result" in events or "end" in events:
        problems.append(f"a W10 killed before its play has lines {events}")
    rig.host.sh("echo 'FBX_CUSTODY_RAIL=the operator s own' > /etc/fbx-custody/service.env && printf '[Service]\\nType=oneshot\\nExecStart=/bin/true\\n' > /etc/systemd/system/fbx-custody-health.service "
                "&& systemctl daemon-reload && systemctl start fbx-custody-health.timer")
    during = state(rig.host)
    rc, out, err = rig.run("cert3", "rollback")
    if rc == 0:
        problems.append("the rollback of a W10 killed before its play exited 0 with a file and a timer another actor made")
    if line_of(state(rig.host), "/etc/fbx-custody/service.env").endswith("absent"):
        problems.append("the rollback removed service.env, which another actor made after the crash")
    if "active" not in line_of(state(rig.host), "fbx-custody-health.timer").split("\t")[-1].split():
        problems.append("the rollback stopped fbx-custody-health.timer, which another actor started")
    problems += [f"the stopped rollback changed {d}" for d in differences(during, state(rig.host))]
    if "/etc/fbx-custody/service.env" not in out + err or "fbx-custody-health.timer" not in out + err:
        problems.append(f"the rollback did not name the objects it could not account for: {(out + err)[-400:]}")
    rig.host.sh("systemctl stop fbx-custody-health.timer && rm -f /etc/fbx-custody/service.env /etc/systemd/system/fbx-custody-health.service && systemctl daemon-reload")
    rc, out, err = rig.run("cert3", "rollback")
    if rc != 0 or differences(before, state(rig.host)):
        problems.append(f"with the actor's objects gone the rollback exited {rc} or the host differs: {(out + err)[-400:]}")
    return problems


def later_edit(rig, before):
    problems = []
    for args in (("W5",), ("W6", COMMIT)):
        rc, out, err = rig.run("cert4", *args)
        if rc != 0:
            return [f"{args[0]} exited {rc}: {(out + err)[-600:]}"]
    played = rig.host.sh("cat /opt/fbx/custody.env").stdout
    rig.host.sh("echo FBX_OPERATOR_EDIT=1 >> /opt/fbx/custody.env")
    during = state(rig.host)
    rc, out, err = rig.run("cert4", "rollback")
    after = state(rig.host)
    if rc == 0 or "/opt/fbx/custody.env" not in out + err:
        problems.append(f"the rollback over a later edit of custody.env exited {rc} or did not name it: {(out + err)[-400:]}")
    if "FBX_OPERATOR_EDIT=1" not in rig.host.sh("cat /opt/fbx/custody.env").stdout:
        problems.append("the rollback overwrote a later edit of custody.env")
    for path in ("/opt/fbx/deploy/compose.pilot-custody.yaml", "/etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf"):
        if line_of(after, path) != line_of(during, path):
            problems.append(f"R6 stopped for custody.env yet changed {path}")
    rig.host.sh("cat > /opt/fbx/custody.env", stdin=played)
    rc, out, err = rig.run("cert4", "rollback")
    if rc != 0 or differences(before, state(rig.host)):
        problems.append(f"with the edit undone the rollback exited {rc} or the host differs: {(out + err)[-400:]}")
    return problems


def forged_lines(rig, before):
    problems = []
    for args in (("W5",), ("W10", COMMIT, DIGEST)):
        rc, out, err = rig.run("cert5", *args)
        if rc != 0:
            return [f"{args[0]} exited {rc}: {(out + err)[-600:]}"]
    path = rig.journal("cert5")
    whole = path.read_text()
    prior = next(json.loads(l) for l in whole.splitlines() if '"step":"W10","event":"prior"' in l)
    duplicate = dict(prior, objects=[{"kind": "file", "path": VICTIM, "present": False}, {"kind": "unit", "path": VICTIM_UNIT, "exists": False, "enabled": "not-found", "active": "inactive"}])
    swapped = json.loads(json.dumps(prior))
    for o in swapped["objects"]:
        if o["path"] == f"{TLS}/client.key":
            o["backup"] = VICTIM
        if o["path"] == "/etc/fbx-custody/service.env":
            o["path"] = VICTIM
    during = state(rig.host)
    for label, text in (("a second prior line", whole + json.dumps(duplicate, separators=(",", ":")) + "\n"),
                        ("a prior line naming another path and backup", whole.replace(json.dumps(prior, separators=(",", ":")), json.dumps(swapped, separators=(",", ":"))))):
        if text == whole:
            problems.append(f"the check could not plant {label}")
            continue
        path.write_text(text)
        rc, out, err = rig.run("cert5", "rollback")
        n = next(i for i, l in enumerate(text.splitlines(), 1) if l not in whole.splitlines())
        if rc == 0 or f"line {n}" not in out + err:
            problems.append(f"a rollback over {label} exited {rc} or did not name line {n}: {(out + err)[-400:]}")
        problems += [f"a rollback over {label} changed {d}" for d in differences(during, state(rig.host))]
    path.write_text(whole)
    rc, out, err = rig.run("cert5", "rollback")
    if rc != 0 or differences(before, state(rig.host)):
        problems.append(f"over the true journal the rollback exited {rc} or the host differs: {(out + err)[-400:]}")
    return problems


def clean_after_acceptance(rig):
    problems = []
    rc, out, err = rig.run("cert6", "W5")
    if rc != 0:
        return [f"W5 exited {rc}: {(out + err)[-600:]}"]
    made = backups(rig.host, "cert6")
    if not made:
        problems.append("W5 made no secret backup, so clean was not tested")
    rc, out, err = rig.run("cert6", "clean")
    if rc == 0 or backups(rig.host, "cert6") != made:
        problems.append(f"clean before W10 ended 0 exited {rc} or removed backups")
    rc, out, err = rig.run("cert6", "W10", COMMIT, DIGEST)
    if rc != 0:
        return problems + [f"W10 exited {rc}: {(out + err)[-600:]}"]
    rc, out, err = rig.run("cert6", "clean")
    left = backups(rig.host, "cert6")
    if rc != 0 or left:
        problems.append(f"clean after W10 ended 0 exited {rc} or left {left}: {(out + err)[-400:]}")
    if not any(l["event"] == "clean" for l in rig.record("cert6")):
        problems.append("clean journaled no line")
    return problems


def clean_with_a_long_journal(rig):
    problems = []
    rig.host.sh(f"head -c {LONG} /dev/zero | tr '\\0' x > /etc/fbx-custody/service.env")
    for name in ("pilot-cert-operator.key", "pilot-cert-operator.pem"):
        (rig.config / name).unlink(missing_ok=True)
    try:
        rc, out, err = rig.run("cert7", "W5")
        if rc != 0:
            return [f"W5 exited {rc}: {(out + err)[-600:]}"]
        rc, out, err = rig.run("cert7", "W10", COMMIT, DIGEST)
        if rc != 0:
            return [f"W10 exited {rc}: {(out + err)[-600:]}"]
        rc, out, err = rig.run("cert7", "clean")
        left = backups(rig.host, "cert7")
        if rc != 0 or left:
            problems.append(f"clean with a journal over the pipe size exited {rc} or left {left}: {(out + err)[-400:]}")
    finally:
        rig.host.sh("rm -f /etc/fbx-custody/service.env")
    return problems


def w10_with_a_long_prior_state(rig):
    problems = []
    rig.host.sh(f"head -c {LONG} /dev/zero | tr '\\0' y > /etc/fbx-custody/service.env")
    for name in ("pilot-cert-operator.key", "pilot-cert-operator.pem"):
        (rig.config / name).unlink(missing_ok=True)
    try:
        rc, out, err = rig.run("cert12", "W5")
        if rc != 0:
            return [f"W5 exited {rc}: {(out + err)[-600:]}"]
        rc, out, err = rig.run("cert12", "W10", COMMIT, DIGEST)
        if rc != 0:
            return [f"W10 over a {LONG}-byte service.env exited {rc}: {(out + err)[-600:]}"]
        prior = [o for l in rig.record("cert12") if l["step"] == "W10" and l["event"] == "prior" and l["host"] == "cert" for o in l["objects"]
                 if o["path"] == "/etc/fbx-custody/service.env"]
        if len(prior) != 1 or base64.b64decode(prior[0].get("content", "")) != b"y" * LONG:
            problems.append(f"W10's prior line does not hold the {LONG}-byte service.env the host had")
    finally:
        rig.host.sh("rm -f /etc/fbx-custody/service.env")
    return problems


HOOK = r"""
_classified = state_of


def state_of(kind, path, data=False):
    seen = _classified(kind, path, data)
    flag = "/etc/fbx-test/hook-after-read"
    if os.path.exists(flag) and open(flag).read().strip() == path:
        os.unlink(flag)
        with open(path, "a") as f:
            f.write("FBX_ACTOR_BETWEEN_READ_AND_WRITE=1\n")
    return seen
"""
LYING_SYSTEMCTL = """#!/bin/sh
if [ -e /etc/fbx-test/systemctl-lies ] && [ "$1" = is-active ] && [ "$2" = fbx-pilot.service ]; then echo active; exit 1; fi
exec /usr/bin/systemctl "$@"
"""
HOLDER = """import fcntl, os, time
fd = os.open("/root/fbx-rollout.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
fcntl.flock(fd, fcntl.LOCK_EX)
open("/run/fbx-test-lock-held", "w").write(str(os.getpid()))
time.sleep(600)
"""


INSTALL_BREAK = r"""#!/bin/sh
/usr/bin/install "$@" || exit
for a; do last="$a"; done
case "$last" in
  */operator-ca.pem) chmod 0444 "$last"; chown root:root "$last" ;;
  */server-ca.pem) chmod 0644 "$last" ;;
esac
"""
W5_FILES = {f"{XTLS}/internal.key": "400 fbx:fbx", f"{XTLS}/internal.pem": "400 fbx:fbx", f"{XTLS}/custody-ca.pem": "400 fbx:fbx",
            f"{XTLS}/operator-ca.pem": "400 fbx:fbx", f"{TLS}/client.key": "400 root:root", f"{TLS}/client.pem": "444 root:root",
            f"{TLS}/server-ca.pem": "444 root:root"}


def w5_tls_modes(rig):
    problems = []
    host = rig.host
    owner = host.sh("stat -c %U:%G /opt/fbx/state/secrets").stdout.strip()
    host.sh("id fbx >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin fbx; chown fbx:fbx /opt/fbx/state/secrets")
    operator = [rig.config / "pilot-cert-operator.key", rig.config / "pilot-cert-operator.pem"]
    kept = rig.tmp / "operator-kept"
    kept.mkdir()

    def own_operator():
        for path in operator:
            if path.exists():
                path.chmod(0o600)
                path.unlink() if (kept / path.name).exists() else path.rename(kept / path.name)
    try:
        own_operator()
        rc, out, err = rig.run("t51", "W5")
        if rc != 0:
            problems.append(f"W5 exited {rc}: {(out + err)[-600:]}")
        got = {}
        for line in host.sh("stat -c '%a %U:%G %n' " + " ".join(W5_FILES), check=False).stdout.splitlines():
            mode, who, path = line.split(" ", 2)
            got[path] = f"{mode} {who}"
        for path, want in W5_FILES.items():
            if got.get(path) != want:
                problems.append(f"W5 left {path} {got.get(path)}, not {want} (plan 1zb section 5's table)")
        host.sh("cat > /usr/local/bin/install && chmod 0755 /usr/local/bin/install", stdin=INSTALL_BREAK)
        own_operator()
        rc, out, err = rig.run("t51b", "W5")
        said = out + err
        if rc == 0:
            problems.append("W5 passed its gate with operator-ca.pem 0444 root and server-ca.pem 0644")
        for name in (f"{XTLS}/operator-ca.pem", f"{TLS}/server-ca.pem"):
            if name not in said:
                problems.append(f"W5's gate did not name {name}: {said[-600:]}")
    finally:
        host.sh(f"rm -f /usr/local/bin/install; chown {owner} /opt/fbx/state/secrets")
        for path in operator:
            if path.exists():
                path.chmod(0o600)
                path.unlink()
            if (kept / path.name).exists():
                (kept / path.name).rename(path)
    return problems


def restored_lines(rig, rollout):
    return [l for l in rig.record(rollout) if l["event"] == "restored"]


def restored_proof(rig, before):
    problems = []
    for args in (("W5",), ("W10", COMMIT, DIGEST)):
        rc, out, err = rig.run("cert8", *args)
        if rc != 0:
            return [f"{args[0]} exited {rc}: {(out + err)[-600:]}"]
    path = rig.journal("cert8")
    whole = path.read_text()
    during = state(rig.host)
    forged = json.dumps({"rollout": "cert8", "step": "R10", "event": "restored", "host": "cert"}, separators=(",", ":"))
    path.write_text(whole + forged + "\n")
    n = len(whole.splitlines()) + 1
    rc, out, err = rig.run("cert8", "rollback")
    if rc == 0 or f"line {n}" not in out + err or "ssh " in rig.log():
        problems.append(f"a rollback over a hand-made restored line with no time exited {rc}, did not name line {n} or reached a host: {(out + err)[-400:]}")
    problems += [f"a rollback over a hand-made restored line with no time changed {d}" for d in differences(during, state(rig.host))]
    wrong = json.dumps({"rollout": "cert8", "step": "R10", "event": "restored", "time": "2026-11-24T00:00:00Z", "host": "cert", "verified": "0" * 64, "removed": 0},
                       separators=(",", ":"))
    path.write_text(whole + wrong + "\n")
    rc, out, err = rig.run("cert8", "rollback")
    if rc != 0 or "by an earlier rollback" in out:
        problems.append(f"a restored line with a wrong digest let the rollback skip R10 or the rollback exited {rc}: {(out + err)[-400:]}")
    problems += [f"after a rollback over a restored line with a wrong digest {d}" for d in differences(before, state(rig.host))]
    lines = [l for l in restored_lines(rig, "cert8") if l["step"] == "R10"]
    true = [l for l in lines if l.get("verified") != "0" * 64]
    if len(true) != 1 or not re.fullmatch("[0-9a-f]{64}", str(true[0].get("verified"))) or true[0].get("removed") != 1:
        problems.append(f"the rollback's restored line holds no host digest or no count of the one removed backup: {true}")
    rc, out, err = rig.run("cert8", "rollback")
    if rc != 0 or "by an earlier rollback" not in out or "ssh " in rig.log():
        problems.append(f"a second rollback did not skip R10 on the host's own proof: exit {rc}: {(out + err)[-300:]}")
    for args in (("W4", COMMIT), ("W10", COMMIT, DIGEST)):
        rc, out, err = rig.run("cert8", *args)
        if rc == 0 or "new rollout id" not in err or "play.sh" in rig.log() or "ssh " in rig.log():
            problems.append(f"{args[0]} under a rollout id whose rollback removed a secret backup exited {rc}, reached a host or did not ask for a new rollout id: {(out + err)[-300:]}")
    problems += [f"the refused W steps changed {d}" for d in differences(before, state(rig.host))]
    for _ in range(2):
        rc, out, err = rig.run("cert9", "W4", COMMIT)
        if rc != 0:
            return problems + [f"W4 exited {rc}: {(out + err)[-600:]}"]
        rc, out, err = rig.run("cert9", "rollback")
        if rc != 0:
            problems.append(f"the rollback of W4 exited {rc}: {(out + err)[-400:]}")
        problems += [f"after W4, its rollback, a W4 rerun and its rollback {d}" for d in differences(before, state(rig.host))]
    return problems


def change_between_read_and_write(rig, before):
    problems = []
    for args in (("W5",), ("W6", COMMIT)):
        rc, out, err = rig.run("cert10", *args)
        if rc != 0:
            return [f"{args[0]} exited {rc}: {(out + err)[-600:]}"]
    rig.host.sh("cat > /run/fbx-test-holder.py", stdin=HOLDER)
    host_play.docker("exec", "-d", rig.host.name, "python3", "-I", "/run/fbx-test-holder.py")
    rig.host.sh("for i in $(seq 1 100); do [ -e /run/fbx-test-lock-held ] && exit 0; sleep 0.1; done; exit 1")
    during = state(rig.host)
    rc, out, err = rig.run("cert10", "rollback")
    rig.host.sh("kill \"$(cat /run/fbx-test-lock-held)\" && rm /run/fbx-test-lock-held")
    if rc == 0 or "/root/fbx-rollout.lock" not in out + err:
        problems.append(f"a rollback while another host call holds the lock exited {rc} or did not name the lock: {(out + err)[-400:]}")
    problems += [f"a rollback while the lock was held changed {d}" for d in differences(during, state(rig.host))]
    host_file = rig.repo / "deploy" / "pilot-cert" / "rollout-host.py"
    real = host_file.read_text()
    host_file.write_text(real + HOOK)
    rig.host.sh("printf /opt/fbx/custody.env > /etc/fbx-test/hook-after-read")
    rc, out, err = rig.run("cert10", "rollback")
    host_file.write_text(real)
    body = rig.host.sh("cat /opt/fbx/custody.env").stdout
    if rig.host.sh("test -e /etc/fbx-test/hook-after-read", check=False).returncode == 0:
        problems.append("the rollback never read /opt/fbx/custody.env, so no change between its read and its write was tested")
    if rc == 0 or "FBX_ACTOR_BETWEEN_READ_AND_WRITE=1" not in body or "/opt/fbx/custody.env" not in out + err:
        problems.append(f"a change made to custody.env after the rollback read it was overwritten, or the rollback exited {rc} or did not name it: {(out + err)[-400:]}")
    rig.host.sh("sed -i '/^FBX_ACTOR_BETWEEN_READ_AND_WRITE=1$/d' /opt/fbx/custody.env")
    rc, out, err = rig.run("cert10", "rollback")
    if rc != 0:
        problems.append(f"with the change undone the rollback exited {rc}: {(out + err)[-400:]}")
    problems += [f"with the change undone, after the rollback {d}" for d in differences(before, state(rig.host))]
    return problems


def systemctl_pairs(rig, before):
    problems = []
    rig.host.sh("cat > /usr/local/sbin/systemctl && chmod 0755 /usr/local/sbin/systemctl && touch /etc/fbx-test/systemctl-lies", stdin=LYING_SYSTEMCTL)
    try:
        rc, out, err = rig.run("cert11", "W6", COMMIT)
    finally:
        rig.host.sh("rm -f /usr/local/sbin/systemctl /etc/fbx-test/systemctl-lies")
    priors = [l for l in rig.record("cert11") if l["event"] == "prior"]
    if rc == 0 or priors or "pilot-play.sh" in rig.log() or "is-active" not in out + err:
        problems.append(f"W6 with an is-active answer of 'active' and exit 1 exited {rc}, journaled {len(priors)} prior lines or ran the play: {(out + err)[-400:]}")
    rc, out, err = rig.run("cert11", "rollback")
    if rc != 0:
        problems.append(f"the rollback of the refused W6 exited {rc}: {(out + err)[-300:]}")
    problems += [f"after the rollback of the refused W6 {d}" for d in differences(before, state(rig.host))]
    return problems


def tasks_of(path, problems):
    found = []
    for play in yaml.safe_load(path.read_text()) or []:
        if "import_playbook" in play:
            found += tasks_of(path.parent / play["import_playbook"], problems)
            continue
        for section in ("pre_tasks", "tasks", "post_tasks", "handlers"):
            found += task_list(play.get(section) or [], path.parent, section == "handlers", problems)
    return found


def task_list(items, base, handler, problems):
    found = []
    for t in items:
        for key in ("ansible.builtin.import_tasks", "ansible.builtin.include_tasks", "import_tasks", "include_tasks"):
            if key in t:
                found += task_list(yaml.safe_load((base / t[key]).read_text()) or [], base, handler, problems)
                break
        else:
            if "block" in t:
                found += task_list(t["block"], base, handler, problems)
                continue
            modules = [k for k in t if k not in KEYWORDS]
            found.append((t.get("name"), modules[0] if len(modules) == 1 else None, t, handler))
    return found


def written(task, problems):
    name, module, t, _ = task
    if module in READS:
        return []
    if module not in WRITES:
        problems.append(f"the task {name!r} uses {module}, whose writes this check cannot list")
        return []
    kind, key = WRITES[module]
    args = t[module] or {}
    target = args.get(key)
    if kind == "file" and module == "ansible.builtin.file" and args.get("state") == "directory":
        problems.append(f"the task {name!r} makes the directory {target}, which no journal lists")
        return []
    if kind == "unit" and target and not re.search(r"\.(service|timer|mount|socket)$", target):
        target += ".service"
    if not isinstance(target, str) or "{{" in target or "loop" in t:
        problems.append(f"the task {name!r} writes {target!r}, not one fixed object")
        return []
    return [[kind, target]]


def w6_scope(rig):
    problems = []
    if shutil.which("ansible-playbook") is None:
        return ["ansible-playbook is required"]
    calls = [l for l in rig.log_w6 if l.startswith("pilot-play.sh ")]
    if len(calls) != 1:
        return [f"W6 called pilot-play.sh {len(calls)} times, not once: {calls}"]
    play = ANSIBLE / ("pilot-custody-overlay.yml" if " overlay=custody " in calls[0] + " " else "pilot-site.yml")
    spec = importlib.util.spec_from_file_location("rollout_host", CERT / "rollout-host.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    manifest = getattr(module, "MANIFEST", None)
    if not isinstance(manifest, dict) or "W6" not in manifest:
        return ["deploy/pilot-cert/rollout-host.py holds no MANIFEST with W6's objects"]
    listed = {(k, p) for k, p in manifest["W6"].get("exchange", [])}
    found = tasks_of(play, problems)
    with tempfile.TemporaryDirectory() as tmp:
        inv = Path(tmp) / "inventory"
        inv.write_text("[pilot]\nlocalhost\n[verifier]\n")
        r = subprocess.run(["ansible-playbook", "--list-tasks", "-i", str(inv), str(play)], capture_output=True, text=True, timeout=300, check=False,
                           env={"PATH": os.environ["PATH"], "HOME": tmp, "LANG": "C.UTF-8", "ANSIBLE_CONFIG": str(ANSIBLE / "ansible.cfg")})
    if r.returncode != 0:
        return problems + [f"ansible-playbook --list-tasks {play.name} exited {r.returncode}: {r.stderr[-300:]}"]
    names = [l.strip().split("\tTAGS:")[0] for l in r.stdout.splitlines() if "\tTAGS:" in l and not l.strip().startswith("play #")]
    parsed = [n for n, _, _, h in found if not h]
    if names != parsed:
        problems.append(f"the tasks this check read from {play.name} are not ansible-playbook's list: {parsed} against {names}")
    objects = set()
    for task in found:
        for kind, target in written(task, problems):
            objects.add((kind, target))
    outside = sorted(objects - listed)
    if outside:
        problems.append(f"{play.name}, which W6 runs, can write {outside}, outside W6's journal list")
    unlisted = sorted(listed - objects)
    if unlisted:
        problems.append(f"W6's journal list names {unlisted}, which {play.name} never writes")
    base = {t.get("name"): t for t in yaml.safe_load((ANSIBLE / "pilot.yml").read_text())[0]["tasks"] + yaml.safe_load((ANSIBLE / "pilot.yml").read_text())[0]["handlers"]}
    for name, _, t, _ in found:
        if name in base and base[name] != t:
            problems.append(f"the overlay's task {name!r} is not plan 1x's task of that name")
    return problems


def play_vars(play_path, doc):
    import jinja2
    env = jinja2.Environment(undefined=jinja2.StrictUndefined)
    env.filters["basename"] = os.path.basename
    raw = {"playbook_dir": str(play_path.parent)}
    for f in doc.get("vars_files", []):
        raw.update(json.loads((play_path.parent / f).read_text()))
    raw.update(doc.get("vars", {}))
    return env, raw


def render(env, raw, text, item=None):
    values = dict(raw, **({"item": item} if item is not None else {}))
    for _ in range(5):
        if not isinstance(text, str) or "{{" not in text:
            return text
        text = env.from_string(text).render(values)
    return text


def play_writes(task, env, raw, problems):
    name, module, t, _ = task
    args = t.get(module) if module else None
    if module in PLAY_READS:
        return []
    if module in ("ansible.builtin.command", "ansible.builtin.shell"):
        if t.get("changed_when") is False:
            return []
        if name not in COMMAND_WRITES:
            problems.append(f"the task {name!r} runs a command this check has no list of writes for, and it is not changed_when: false")
            return []
        return [list(o) for o in COMMAND_WRITES[name]]
    if not isinstance(args, dict):
        problems.append(f"the task {name!r} uses {module}, whose writes this check cannot list")
        return []
    items = [None]
    if "loop" in t:
        items = t["loop"] if isinstance(t["loop"], list) else render(env, raw, "{{ " + t["loop"].strip("{} ") + " | tojson }}")
        if isinstance(items, str):
            items = json.loads(items)
    out = []
    for item in items:
        def r(v):
            return render(env, raw, v, item)
        if module == "ansible.builtin.apt":
            if "deb" in args:
                out.append(["package", r(args["deb"])])
            names = args.get("name") or []
            for n in [names] if isinstance(names, str) else names:
                out.append(["package", r(n)])
            if args.get("update_cache") and not names and "deb" not in args:
                out.append(["apt-lists", "/var/lib/apt/lists"])
        elif module in ("ansible.builtin.systemd_service", "ansible.builtin.systemd", "ansible.builtin.service"):
            unit = r(args["name"])
            out.append(["unit", unit if re.search(r"\.(service|timer|mount|socket)$", unit) else unit + ".service"])
        elif module in ("ansible.builtin.copy", "ansible.builtin.template"):
            dest = r(args["dest"])
            out.append(["directory", dest.rstrip("/")] if dest.endswith("/") else ["file", dest])
        elif module == "ansible.builtin.get_url":
            out.append(["file", r(args["dest"])])
        elif module == "ansible.builtin.unarchive":
            out.append(["directory", r(args["dest"])])
        elif module == "ansible.builtin.file":
            out.append(["directory" if args.get("state") == "directory" else "file", r(args.get("path") or args.get("dest"))])
        elif module in ("ansible.builtin.user", "ansible.builtin.group"):
            out.append([module.rsplit(".", 1)[1], r(args["name"])])
        else:
            problems.append(f"the task {name!r} uses {module}, whose writes this check cannot list")
    return out


def play_scope(step, play):
    problems = []
    if shutil.which("ansible-playbook") is None:
        return ["ansible-playbook is required"]
    spec = importlib.util.spec_from_file_location("rollout_host", CERT / "rollout-host.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    manifest, reported = getattr(module, "MANIFEST", {}), getattr(module, "REPORTED", None)
    if not isinstance(reported, dict) or step not in reported:
        return [f"deploy/pilot-cert/rollout-host.py holds no REPORTED list for {step}: what its play leaves and the journal does not remove"]
    journaled = {("unit", p) if k == "unit" else ("file", p) for k, p in manifest[step]["cert"]}
    listed = {tuple(o) for o in reported[step]}
    path = CERT / "ansible" / play
    doc = yaml.safe_load(path.read_text())[0]
    env, raw = play_vars(path, doc)
    found = tasks_of(path, problems)
    with tempfile.TemporaryDirectory() as tmp:
        inv = Path(tmp) / "inventory"
        inv.write_text("[cert_custody]\nlocalhost\n")
        r = subprocess.run(["ansible-playbook", "--list-tasks", "-i", str(inv), str(path)], capture_output=True, text=True, timeout=300, check=False,
                           env={"PATH": os.environ["PATH"], "HOME": tmp, "LANG": "C.UTF-8", "ANSIBLE_CONFIG": str(CERT / "ansible" / "ansible.cfg")})
    if r.returncode != 0:
        return problems + [f"ansible-playbook --list-tasks {play} exited {r.returncode}: {r.stderr[-300:]}"]
    names = [l.strip().split("\tTAGS:")[0] for l in r.stdout.splitlines() if "\tTAGS:" in l and not l.strip().startswith("play #")]
    parsed = [n for n, _, _, h in found if not h]
    if names != parsed:
        problems.append(f"the tasks this check read from {play} are not ansible-playbook's list: {parsed} against {names}")
    objects = set()
    for task in found:
        for kind, target in play_writes(task, env, raw, problems):
            objects.add(("file", target) if kind == "file" else (kind, target))
    neither = sorted(objects - journaled - listed)
    if neither:
        problems.append(f"{play}, which {step} runs, writes {neither}, on neither {step}'s journal list nor its reported list")
    both = sorted(journaled & listed)
    if both:
        problems.append(f"{both} are on both of {step}'s lists")
    for label, side in (("journal", journaled), ("reported", listed)):
        never = sorted(side - objects)
        if never:
            problems.append(f"{step}'s {label} list names {never}, which {play} never writes")
    return problems


def main():
    for tool in ("docker", "openssl", "ansible-playbook"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    image = host = None
    try:
        image = host_play.build(run)
        host = host_play.Host(run, image)
        secret_text = plant(host)
        before = state(host)
        with tempfile.TemporaryDirectory() as tmp:
            rig = Rig(Path(tmp), host)
            rig.log_w6 = []
            original = rig.run

            def run_and_keep(*args):
                out = original(*args)
                if len(args) > 1 and args[1] == "W6" and not rig.log_w6:
                    rig.log_w6 = rig.log().splitlines()
                return out
            rig.run = run_and_keep
            check("S5.11a", "a_rollout_that_did_nothing_rolls_back_nothing_and_bad_calls_are_refused", never_began, rig, before)
            check("S5.11b", "a_half_done_w4_rolls_back_to_the_state_before_it_and_a_cut_journal_is_refused", partial_rollout, rig, before)
            check("S5.11", "rollback_touches_only_what_this_rollout_made", full_rollout, rig, secret_text, before)
            check("S5.11c", "w6_runs_a_play_that_writes_only_what_its_journal_lists", w6_scope, rig)
            check("S5.11d", "after_a_crash_rollback_leaves_what_another_actor_made", crash_then_another_actor, rig, before)
            check("S5.11e", "rollback_stops_on_a_later_edit_and_touches_nothing_more", later_edit, rig, before)
            check("S5.11f", "a_forged_or_duplicated_journal_line_is_refused_by_line", forged_lines, rig, before)
            check("S5.11h", "a_restored_line_skips_a_step_only_on_the_hosts_proof_and_no_w_step_follows_removed_backups", restored_proof, rig, before)
            check("S5.11i", "a_held_lock_or_a_change_between_read_and_write_stops_with_the_object_untouched", change_between_read_and_write, rig, before)
            check("S5.11j", "a_systemctl_answer_outside_the_pinned_pairs_is_refused", systemctl_pairs, rig, before)
            check("S5.11g", "clean_removes_the_backups_only_after_w10", clean_after_acceptance, rig)
            check("S5.11m", "clean_removes_every_hosts_backups_whatever_the_journal_size", clean_with_a_long_journal, rig)
            check("S5.11n", "a_w_step_journals_a_prior_state_over_the_argument_limit", w10_with_a_long_prior_state, rig)
            check("T5.1", "w5_installs_exchange_files_0400_fbx_and_its_gate_reads_all_eight", w5_tls_modes, rig)
            check("S5.11k", "w4s_node_play_writes_only_journaled_or_reported_objects", play_scope, "W4", "node.yml")
            check("S5.11l", "w10s_custody_play_writes_only_journaled_or_reported_objects", play_scope, "W10", "custody.yml")
    finally:
        if host is not None:
            host_play.docker("rm", "-f", "-v", host.name, check=False, timeout=300)
        if image:
            host_play.docker("image", "rm", image, check=False)
    failed = 0
    for number, name, problems in results:
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed or len(results) != 16:
        sys.exit(1)


if __name__ == "__main__":
    main()
