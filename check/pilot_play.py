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
KRATOS_UID = "10000"
TEST_BUCKET = "fbx-pilot-test-records-688090942172-us-east-1-an"
PRIMARY_BUCKET = "fbx-pilot-records-primary-688090942172-us-east-1-an"
DIGEST = "sha256:" + "0" * 64
BOUND_S = 120
STACK = ROOT / "deploy" / "aws" / "terraform" / "pilot" / "stack.tf"
PHASE_ENV = "/opt/fbx/phase-exchange.env"
WANT_ENV = {
    "certification": {"FBX_ENVIRONMENT": "certification", "FBX_RETENTION_DAYS": "1", "FBX_BACKUP_POSITION": "primary",
                      "FBX_RECORDS_BUCKET": TEST_BUCKET},
    "production": {"FBX_ENVIRONMENT": "production", "FBX_RETENTION_DAYS": "2557", "FBX_BACKUP_POSITION": "verifier",
                   "FBX_RECORDS_BUCKET": PRIMARY_BUCKET},
}
FRONT_LOG_TASKS = "pilot-front-log.yml"
FRONT_LOG_DIR = "/opt/fbx/caddy/log"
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


class Host:
    def __init__(self, run, image, label, docker_up=True):
        self.name = f"{run}-{label}"
        docker("run", "-d", "--name", self.name, "-v", f"{ROOT}:/repo:ro", "--privileged", "-v", "/var/lib/docker", image)
        if docker_up:
            sh(self.name, "nohup dockerd > /var/log/dockerd.log 2>&1 &")
            up = sh(self.name, f"for i in $(seq 1 {BOUND_S}); do docker info >/dev/null 2>&1 && exit 0; sleep 1; done; tail -20 /var/log/dockerd.log; exit 1",
                    check=False, timeout=BOUND_S + 30)
            if up.returncode != 0:
                fail(f"dockerd did not start in the Debian host {self.name}: {up.stdout[-600:]}")

    def controller(self, password, invites=True, smtp_mode="0600"):
        sh(self.name, f"install -d -m 0700 {CONFIG}")
        if invites:
            sh(self.name, f"printf 'tester-a@example.test\\ntester-b@example.test\\n' > {INVITES}; chmod 0600 {INVITES}")
        docker("exec", "-i", self.name, "bash", "-c", f"umask 077; cat > {SMTP}; chmod {smtp_mode} {SMTP}",
               stdin=f"courier:\n  smtp:\n    connection_uri: smtp://AKIACHECK:{password}@email-smtp.us-east-1.amazonaws.com:587/\n")

    def play(self, phase):
        extra = {
            "phase": phase,
            "images": {f"fbx-{s}": f"registry.example.test/fbx-{s}@{DIGEST}" for s in ("exchange", "minio", "chrony", "front")},
            "primary_bucket": PRIMARY_BUCKET, "backup_bucket": "fbx-pilot-records-backup-688090942172-us-west-2-an",
            "test_bucket": TEST_BUCKET, "primary_region": "us-east-1", "backup_region": "us-west-2",
            "aws_account_id": "688090942172", "pilot_domain": "pilot.example.test",
            "invites_file": INVITES, "smtp_file": SMTP,
        }
        r = docker("exec", self.name, "ansible-playbook", "-vv", "-i", "localhost,", "/repo/check/pilot_play/phase.yml",
                   "-e", json.dumps(extra), check=False, timeout=900)
        return r.returncode, r.stdout + r.stderr

    def env(self):
        r = sh(self.name, "cat /opt/fbx/host.env", check=False)
        return dict(line.split("=", 1) for line in r.stdout.splitlines() if "=" in line) if r.returncode == 0 else {}

    def exists(self, path):
        return sh(self.name, f"test -e {path}", check=False).returncode == 0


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
    check("3.1", "play_refuses_without_the_invite_file_or_with_a_wide_secret", problems)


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
                problems.append(f"{phase}: the six files do not merge: {error}")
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
    shim = (
        "#!/bin/sh\n"
        "echo \"$*\" >> /var/log/systemctl.calls\n"
        "case \"$1\" in\n"
        "  stop|restart) ids=$(docker ps -aq --filter label=com.docker.compose.project=fbx); [ -z \"$ids\" ] || docker rm -f $ids >/dev/null ;;\n"
        "esac\n"
    )
    docker("exec", "-i", host.name, "bash", "-c", "cat > /usr/local/bin/systemctl; chmod 755 /usr/local/bin/systemctl", stdin=shim)
    seed = ("docker volume create --label com.docker.compose.project=fbx --label com.docker.compose.volume=postgres fbx_postgres >/dev/null; "
            "install -d -m 0700 /opt/fbx/state/secrets; echo key > /opt/fbx/state/secrets/master_key")
    sh(host.name, seed)
    sh(host.name, "systemctl restart fbx-pilot")
    if sh(host.name, "docker volume inspect fbx_postgres", check=False).returncode != 0:
        problems.append("restart removed fbx_postgres")
    if not host.exists("/opt/fbx/state/secrets/master_key"):
        problems.append("restart removed /opt/fbx/state")
    wipe = AWS / "pilot-wipe.sh"
    if not wipe.is_file():
        problems.append(f"{wipe.relative_to(ROOT)} does not exist")
    else:
        r = sh(host.name, "/repo/deploy/aws/pilot-wipe.sh", check=False)
        if r.returncode != 0:
            problems.append(f"pilot-wipe.sh exited {r.returncode}: {(r.stdout + r.stderr)[-400:]}")
        if sh(host.name, "docker volume inspect fbx_postgres", check=False).returncode == 0:
            problems.append("after the wipe fbx_postgres is still there")
        if host.exists("/opt/fbx/state"):
            problems.append("after the wipe /opt/fbx/state is still there")
        calls = sh(host.name, "cat /var/log/systemctl.calls", check=False).stdout.splitlines()
        if "stop fbx-pilot" not in calls:
            problems.append(f"the wipe did not stop the unit first: {calls}")
        sh(host.name, seed)
        r = sh(host.name, "/repo/deploy/aws/pilot-wipe.sh && /repo/deploy/aws/pilot-wipe.sh", check=False)
        if r.returncode != 0:
            problems.append(f"a second wipe of an already wiped host exited {r.returncode}: {(r.stdout + r.stderr)[-300:]}")
    check("3.7", "wipe_leaves_neither_volume_nor_secrets_and_restart_keeps_both", problems)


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
    def __init__(self, run, image, label, mounts=()):
        self.name = f"{run}-{label}"
        docker("run", "-d", "--name", self.name, "-v", f"{ROOT}:/repo:ro", "--privileged", "--cgroupns=private", "--tmpfs", "/run",
               "--tmpfs", "/run/lock", "-v", "/var/lib/docker", *mounts, "--entrypoint", "/sbin/init", image)
        up = sh(self.name, f"for i in $(seq 1 {BOUND_S}); do s=$(systemctl is-system-running 2>/dev/null || true); "
                "case $s in running|degraded) echo $s; exit 0 ;; esac; sleep 1; done; systemctl list-jobs; exit 1", check=False, timeout=BOUND_S + 30)
        if up.returncode != 0:
            fail(f"systemd did not come up in the Debian 13 host {self.name}: {(up.stdout + up.stderr)[-800:]}")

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


def probe_image():
    found = re.findall(r"^COPY --from=(caddy:\S+) /usr/bin/caddy ", (DEPLOY / "front" / "Dockerfile").read_text(), re.M)
    if len(found) != 1 or "@sha256:" not in found[0]:
        fail(f"deploy/front/Dockerfile does not copy Caddy from one image pinned by digest: {found}")
    if docker("image", "inspect", found[0], check=False).returncode != 0:
        docker("pull", found[0])
    return docker("image", "inspect", "-f", "{{.Id}}", found[0]).stdout.strip()


def journal_keeps_container_logs(run, image):
    number, name = "3.10", "journal_is_bounded_and_keeps_a_container_log_after_a_recreate"
    tasks = AWS / "ansible" / "pilot-journald.yml"
    if not tasks.is_file():
        check(number, name, ["deploy/aws/ansible/pilot-journald.yml does not exist"])
        return
    handlers = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]["handlers"]
    playbook = yaml.safe_dump([{"name": "The journald tasks of the pilot play, with its own handlers", "hosts": "localhost", "connection": "local",
                                "become": True, "vars": {"aws": "/repo/deploy/aws"},
                                "tasks": [{"name": "The journal", "ansible.builtin.import_tasks": str(Path("/repo") / tasks.relative_to(ROOT))}],
                                "handlers": handlers}], sort_keys=False)
    host = SystemdHost(run, image, "journal", ("--tmpfs", "/var/log/journal:size=4g"))
    sh(host.name, "systemctl enable --now docker.service")
    before = host.invocations("systemd-journald")
    rc, out = host.play(playbook)
    after = host.invocations("systemd-journald")
    problems = []
    if rc != 0:
        problems.append(f"the journald play exited {rc}: {out[-800:]}")
    if not before or not after or before == after:
        problems.append(f"systemd-journald was not restarted: {before} then {after}")
    bound = sh(host.name, "journalctl -b -u systemd-journald -o cat --no-pager", check=False).stdout
    if not re.search(r"System Journal \(/var/log/journal/[0-9a-f]+\) is [^,]+, max 1(\.0)?G,", bound):
        problems.append(f"journald does not report a persistent system journal with max 1.0G: {bound[-600:]}")
    probe = f"fbx-log-probe:{run}"
    docker("tag", probe_image(), probe)
    saved = subprocess.run(f"docker save {probe} | docker exec -i {host.name} docker load", shell=True, capture_output=True,
                           text=True, timeout=600, check=False)
    docker("image", "rm", probe, check=False)
    if saved.returncode != 0:
        problems.append(f"the probe image did not load into the stand-in: {saved.stderr[-400:]}")
    flags = f"--log-driver {pilot_compose.LOGGING['driver']} " + " ".join(f"--log-opt {k}='{v}'" for k, v in pilot_compose.LOGGING["options"].items())
    marks = [f"fbx-journal-{secrets.token_hex(6)}" for _ in range(2)]
    for mark in marks:
        r = sh(host.name, f"docker run --name fbx-log-probe {flags} --entrypoint sh {probe} -c 'echo {mark}' >/dev/null && "
               f"docker logs fbx-log-probe && docker rm fbx-log-probe >/dev/null", check=False)
        if r.returncode != 0 or mark not in r.stdout + r.stderr:
            problems.append(f"docker logs did not read {mark} from the journald driver: {(r.stdout + r.stderr)[-400:]}")
    kept = sh(host.name, "journalctl CONTAINER_NAME=fbx-log-probe -o cat --no-pager", check=False).stdout
    for mark in marks:
        if mark not in kept:
            problems.append(f"after the container was removed the journal no longer holds {mark}")
    rc, out = host.play(playbook)
    if rc != 0 or "changed=0" not in out:
        problems.append(f"a second journald play exited {rc} and was not changed=0: {out[-400:]}")
    check(number, name, problems)


def front_log_tightened(run, image):
    number, name = "3.11", "an_upgrade_leaves_every_front_log_file_65532_and_0640"
    tasks = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())[0]["tasks"]
    dirs = [t for t in tasks if t.get("name") == "Caddy's directories"]
    files = [t for t in tasks if t.get("ansible.builtin.import_tasks") == FRONT_LOG_TASKS]
    if len(dirs) != 1 or len(files) != 1 or not (AWS / "ansible" / FRONT_LOG_TASKS).is_file():
        check(number, name, [f"pilot.yml has {len(dirs)} Caddy's directories tasks and {len(files)} imports of {FRONT_LOG_TASKS}, not one each, or the file is missing"])
        return
    playbook = yaml.safe_dump([{"name": "The front log's tasks of the pilot play", "hosts": "localhost", "connection": "local", "become": True,
                                "tasks": [dirs[0], {"name": files[0]["name"], "ansible.builtin.import_tasks": f"/repo/deploy/aws/ansible/{FRONT_LOG_TASKS}"}]}],
                              sort_keys=False)
    host = SystemdHost(run, image, "frontlog")
    old = ["access.log", "access-2026-11-01T00-00-00.000.log.gz", "access-2026-11-02T00-00-00.000.log"]
    sh(host.name, f"install -d -m 0777 -o 1000 -g 1000 {FRONT_LOG_DIR} && "
       + " && ".join(f"install -m 0666 -o 1000 -g 1000 /dev/null {FRONT_LOG_DIR}/{f}" for f in old))
    problems = []
    rc, out = host.play(playbook)
    if rc != 0:
        problems.append(f"the front log's play exited {rc}: {out[-800:]}")
    held = sorted(sh(host.name, f"stat -c '%a %u %g %n' {FRONT_LOG_DIR} {FRONT_LOG_DIR}/*", check=False).stdout.splitlines())
    want = sorted([f"750 65532 65532 {FRONT_LOG_DIR}"] + [f"640 65532 65532 {FRONT_LOG_DIR}/{f}" for f in old])
    if held != want:
        problems.append(f"after the play the log's modes and owners are {held}, not {want}")
    rc, out = host.play(playbook)
    if rc != 0 or "changed=0" not in out:
        problems.append(f"a second front log play exited {rc} and was not changed=0: {out[-400:]}")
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
        production_refuses_certification(cert, prod)
        invite_replace(cert)
        unmarked_host_fails_closed(run, image)
        wipe_and_restart(run, image)
        resolver_off(run, image)
        journal_keeps_container_logs(run, image)
        front_log_tightened(run, image)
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
    if failed or len(results) != 11:
        sys.exit(1)


if __name__ == "__main__":
    main()
