import json
import os
import secrets
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pilot_cert_play as host_play

ROOT = Path(__file__).resolve().parent.parent
CERT = ROOT / "deploy" / "pilot-cert"
SCRIPT = CERT / "rollout.sh"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
DIGEST = "sha256:" + "a" * 64
LAUNCH = "1d2c3b4a" * 8
TLS = "/etc/fbx-custody/tls"
XTLS = "/opt/fbx/state/secrets/tls"
PLANTED_FILES = {"/etc/chrony/chrony.conf": ("0640", "root", "adm"), "/opt/fbx/deploy/compose.pilot-custody.yaml": ("0644", "root", "root"),
                 "/etc/systemd/system/fbx-custody-health.timer": ("0644", "root", "root"),
                 "/etc/systemd/system/amazon-cloudwatch-agent.service": ("0644", "root", "root")}
PLANTED_SECRETS = {f"{TLS}/client.key": ("0600", "root", "root"), f"{XTLS}/internal.key": ("0400", "root", "root")}
UNITS = ["fbx-node-measure-testnet4.timer", "bitcoind-testnet4.service", "srv-bitcoin\\x2dtestnet4.mount", "chrony.service", "amazon-cloudwatch-agent.service",
         "fbx-pilot.service", "fbx-custody-health.timer", "fbx-custody-passphrase.timer", "fbx-custody.service"]
PATHS = ["/etc/chrony/chrony.conf", "/etc/ssh/sshd_config.d/10-fbx.conf", "/etc/systemd/system/srv-bitcoin\\x2dtestnet4.mount",
         "/etc/systemd/system/bitcoind-testnet4.service", "/etc/systemd/system/fbx-node-measure-testnet4.service",
         "/etc/systemd/system/fbx-node-measure-testnet4.timer", "/opt/fbx/verify.py", "/opt/fbx/bitcoin_install.py", "/usr/local/lib/fbx/node_measure.py",
         "/usr/local/lib/fbx/testnet4-wallet.sh", "/opt/aws/amazon-cloudwatch-agent/etc/fbx-node.json", f"{TLS}/client.key", f"{TLS}/client.pem",
         f"{TLS}/server-ca.pem", f"{XTLS}/internal.key", f"{XTLS}/internal.pem", f"{XTLS}/custody-ca.pem", f"{XTLS}/operator-ca.pem", "/opt/fbx/custody.env",
         "/etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf", "/opt/fbx/deploy/compose.pilot-custody.yaml", "/etc/fbx-custody/service.env",
         "/etc/systemd/system/fbx-custody.service", "/etc/systemd/system/fbx-custody-health.service", "/etc/systemd/system/fbx-custody-health.timer",
         "/etc/systemd/system/fbx-custody-passphrase.service", "/etc/systemd/system/fbx-custody-passphrase.timer", "/usr/local/lib/fbx/custody-passphrase",
         "/usr/local/lib/fbx/custody-health", "/opt/aws/amazon-cloudwatch-agent/etc/fbx-custody.json", "/etc/systemd/system/fbx-pilot.service"]
KEPT = ["/srv/bitcoin-testnet4/fbx-wallet-evidence.json", "/srv/bitcoin-testnet4/backup/descriptors.age"]
SLEEPER = "[Unit]\nDescription={name}\n[Service]\nExecStart=/bin/sleep infinity\n[Install]\nWantedBy=multi-user.target\n"
TICKER = "[Unit]\nDescription={name}\n[Timer]\nOnCalendar=hourly\n[Install]\nWantedBy=timers.target\n"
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
ON_HOST <<'HOST'
echo FBX_PRIVATE_IP=172.31.33.120 > /opt/fbx/custody.env
install -d /etc/systemd/system/fbx-pilot.service.d
printf '[Service]\nEnvironmentFile=/opt/fbx/custody.env\n' > /etc/systemd/system/fbx-pilot.service.d/custody-listeners.conf
echo "# the play's overlay" >> /opt/fbx/deploy/compose.pilot-custody.yaml
chmod 0440 /opt/fbx/state/secrets/tls/internal.key
systemctl daemon-reload
systemctl restart fbx-pilot.service
HOST
""",
    "deploy/pilot-cert/testnet4-wallet.sh": r"""#!/usr/bin/env bash
printf 'testnet4-wallet.sh %s\n' "$*" >> "$FAKE/log"
[ "$1" = restore ] || exit 2
echo '{"stage":"restore-verified","wallet":"fbx-pilot-testnet4"}' > "$5"
""",
}
FAKE_CURL = "#!/bin/sh\nprintf '{\"launch\":\"%s\"}\\n200' " + LAUNCH + "\n"
results = []


def check(number, name, problems):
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
                           timeout=600, check=False)
        return r.returncode, r.stdout, r.stderr

    def record(self, rollout):
        p = self.config / f"pilot-cert-rollout-{rollout}.jsonl"
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []


def plant(host):
    host.sh("install -d -m 0755 /dev/disk/by-id /etc/fbx-custody /etc/fbx-custody/tls /opt/fbx/deploy /opt/fbx/state /opt/fbx/state/secrets /opt/fbx/state/secrets/tls /usr/local/lib/fbx")
    host.sh("cat > /usr/local/bin/curl && chmod 0755 /usr/local/bin/curl", stdin=FAKE_CURL)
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
    host.sh("cat > /etc/systemd/system/fbx-pilot.service", stdin=SLEEPER.format(name="plan 1x's stack"))
    host.sh("systemctl daemon-reload && systemctl enable --now fbx-pilot.service amazon-cloudwatch-agent.service")
    return secret_text


def state(host):
    script = r"""
for p in "$@"; do
  if [ -e "$p" ]; then printf '%s\t%s\t%s\n' "$p" "$(stat -c '%a %U %G' "$p")" "$(sha256sum "$p" | cut -d' ' -f1)"; else printf '%s\tabsent\n' "$p"; fi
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
            problems.append(f"{args[0]} exited {rc}: {(out + err)[-700:]}")
            return problems
    lines = rig.record("cert1")
    priors = [(l["step"], l["host"]) for l in lines if l["event"] == "prior"]
    if priors != [("W4", "cert"), ("W5", "cert"), ("W5", "exchange"), ("W6", "exchange"), ("W10", "cert")]:
        problems.append(f"the prior state lines are {priors}, not one per step and host, taken once (the W4 rerun must keep the first run's)")
    w4 = next((l for l in lines if l["event"] == "prior" and l["step"] == "W4"), {"objects": []})
    chrony = next((o for o in w4["objects"] if o["path"] == "/etc/chrony/chrony.conf"), {})
    if chrony.get("sha256") != next(b.split("\t")[2] for b in before if b.startswith("/etc/chrony/chrony.conf\t")):
        problems.append("W4's prior line does not hold chrony.conf as it was before the first, failed W4")
    order = [(l["step"], l["event"]) for l in lines if l["step"] == "W10"]
    if order[:3] != [("W10", "begin"), ("W10", "prior"), ("W10", "intent")] or order[-1] != ("W10", "end"):
        problems.append(f"W10's lines are {order}, not begin, prior, intent, then the write and its end")
    path = rig.config / "pilot-cert-rollout-cert1.jsonl"
    text = path.read_text()
    if stat.S_IMODE(path.stat().st_mode) != 0o600:
        problems.append("the rollout journal is not 0600")
    made = rig.host.sh(f"cat {TLS}/client.key {XTLS}/internal.key").stdout
    for secret in [*secret_text.values(), made]:
        for line in secret.splitlines():
            if "PRIVATE KEY" not in line and len(line) > 20 and line in text:
                problems.append("the rollout journal holds a private key's text")
    backups = rig.host.sh("stat -c '%a %n' /root/fbx-rollout /root/fbx-rollout/cert1 /root/fbx-rollout/cert1/* /root/fbx-rollout/cert1/*/*").stdout.split("\n")
    for line in filter(None, backups):
        mode, name = line.split(" ", 1)
        want = "400" if name.count("/") == 5 else "700"
        if mode != want:
            problems.append(f"the secret backup {name} is {mode}, not {want}")
    if not any(o.get("backup") for l in lines if l["event"] == "prior" for o in l["objects"] if o["path"] == f"{TLS}/client.key" and o["present"]):
        problems.append("W5's prior line has no root-only backup path for the client key present before it")
    during = state(rig.host)
    if not differences(before, during):
        problems.append("the stub plays changed nothing, so the rollback was not tested")
    rc, out, err = rig.run("cert1", "rollback")
    if rc != 0:
        problems.append(f"the rollback exited {rc}: {(out + err)[-900:]}")
    after = state(rig.host)
    problems += [f"after the rollback {d}" for d in differences(before, after)]
    for path in KEPT:
        if rig.host.sh(f"test -e {path}", check=False).returncode != 0:
            problems.append(f"the rollback removed {path}, which R7 keeps")
    if not (rig.config / "pilot-cert-backup" / "descriptors.age").is_file() or "kept: the wallet" not in out:
        problems.append("R7 did not keep and report the wallet and the fetched backup")
    rc, out, err = rig.run("cert1", "rollback")
    if rc != 0 or differences(before, state(rig.host)):
        problems.append(f"a second rollback exited {rc} or changed the host: {(out + err)[-400:]}")
    return problems


def partial_rollout(rig, before):
    problems = []
    (rig.fake / "fail-node-play").touch()
    rc, _, _ = rig.run("cert2", "W4", COMMIT)
    (rig.fake / "fail-node-play").unlink()
    if rc == 0:
        problems.append("the failing W4 exited 0")
    if differences(before, state(rig.host)) == []:
        problems.append("the failed W4 changed nothing, so its rollback was not tested")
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
    for args, said in ((("W1",), "not this script's"), (("W4",), "usage"), (("W10", COMMIT, "sha256:abc"), "usage"), (("W5", "x"), "usage")):
        rc, out, err = rig.run("refused", *args)
        if rc != 2 or said not in err or rig.log().strip():
            problems.append(f"rollout.sh {' '.join(args)} exited {rc} or acted, not a refusal (exit 2) naming '{said}'")
    (rig.fake / "account").write_text("361248982964\n")
    rc, _, err = rig.run("other", "W5")
    (rig.fake / "account").write_text("688090942172\n")
    if rc == 0 or "not the pilot's 688090942172" not in err or (rig.config / "pilot-cert-rollout-other.jsonl").exists():
        problems.append("with another account's credentials W5 went on or wrote a journal")
    (rig.fake / "instance").write_text(host_play.MAINNET_INSTANCE + "\n")
    rc, _, err = rig.run("mainnet", "W4", COMMIT)
    (rig.fake / "instance").write_text(host_play.INSTANCE + "\n")
    if rc == 0 or "mainnet node's instance" not in err or "ssh " in rig.log():
        problems.append("W4 reached a host with the mainnet instance id from the module's output")
    return problems


def main():
    if shutil.which("docker") is None or shutil.which("openssl") is None:
        sys.exit("FAIL: docker and openssl are required")
    run = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    image = host = None
    try:
        image = host_play.build(run)
        host = host_play.Host(run, image)
        secret_text = plant(host)
        before = state(host)
        with tempfile.TemporaryDirectory() as tmp:
            rig = Rig(Path(tmp), host)
            check("S5.11a", "a_rollout_that_did_nothing_rolls_back_nothing_and_bad_calls_are_refused", never_began(rig, before))
            check("S5.11b", "a_half_done_w4_rolls_back_to_the_state_before_it", partial_rollout(rig, before))
            check("S5.11", "rollback_touches_only_what_this_rollout_made", full_rollout(rig, secret_text, before))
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
    if failed or len(results) != 3:
        sys.exit(1)


if __name__ == "__main__":
    main()
