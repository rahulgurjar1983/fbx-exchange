import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
DEPLOY = ROOT / "deploy"
AWS = DEPLOY / "aws"
ORDER = ["compose.yaml", "compose.identity.yaml", "compose.invites.yaml", "compose.cert.yaml", "compose.pilot.yaml",
         "compose.pilot-identity.yaml"]
DOMAIN = "pilot.example.test"
SMTP_FILE = "/run/fbx-secrets/kratos.smtp.yml"
IDENTITY_SETTINGS = ["FBX_KRATOS_PUBLIC_URL", "FBX_KRATOS_ADMIN_URL", "FBX_CSRF_KEY_FILE", "FBX_PAGE_ORIGIN",
                     "FBX_REGISTRATION_INVITES"]
PHASES = {
    "certification": {"FBX_ENVIRONMENT": "certification", "FBX_RETENTION_DAYS": "1", "FBX_BACKUP_POSITION": "primary",
                      "FBX_RECORDS_BUCKET": "fbx-pilot-test-records-688090942172-us-east-1-an"},
    "production": {"FBX_ENVIRONMENT": "production", "FBX_RETENTION_DAYS": "2557", "FBX_BACKUP_POSITION": "verifier",
                   "FBX_RECORDS_BUCKET": "fbx-pilot-records-primary-688090942172-us-east-1-an"},
}
DIGEST = "sha256:" + "0" * 64
STACK = AWS / "terraform" / "pilot" / "stack.tf"
LOGGING = {"driver": "journald", "options": {"tag": "{{.Name}}"}}
JOURNALD = AWS / "journald.host.conf"
JOURNALD_WANT = "[Journal]\nStorage=persistent\nSystemMaxUse=1G\nSystemMaxFileSize=64M\nMaxRetentionSec=30day\n"
JOURNALD_DEST = "/etc/systemd/journald.conf.d/10-fbx.conf"
JOURNALD_HANDLER = {"name": "Restart systemd-journald", "ansible.builtin.systemd_service": {"name": "systemd-journald", "state": "restarted"}}
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))


def shipped():
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())
    tasks = [t for t in play[0]["tasks"] if t.get("name") == "The stack's files"]
    if len(tasks) != 1:
        fail("pilot.yml has no single task named \"The stack's files\"")
    files = {}
    for item in tasks[0]["loop"]:
        src = item["src"].replace("{{ deploy }}", str(DEPLOY)).replace("{{ aws }}", str(AWS))
        files[item["dest"]] = Path(src)
    return files


def unit_files():
    lines = {}
    for line in (AWS / "fbx-pilot.service").read_text().splitlines():
        key, _, value = line.partition("=")
        if key in ("ExecStart", "ExecStop"):
            words = value.split()
            lines[key] = [words[i + 1] for i, w in enumerate(words) if w == "-f"]
    return lines


def test_expiry_days():
    found = re.findall(r"(?m)^  test_expiry_days += ([0-9]+)$", STACK.read_text())
    return found[0] if len(found) == 1 else None


def phase_file(state, phase):
    days = test_expiry_days()
    path = state / f"{phase}-exchange.env"
    path.write_text(f"FBX_ARCHIVE_EXPIRY_DAYS={days}\n" if phase == "certification" and days else "")
    return path


def host_env(secrets, invites, phase):
    return {
        "FBX_PHASE_ENV": str(phase_file(secrets.parent, phase)),
        "PATH": "/usr/bin:/bin:/usr/local/bin",
        "FBX_SECRETS": str(secrets),
        "FBX_INVITES_DIR": str(invites),
        "FBX_UID": "999",
        "FBX_GID": "999",
        "FBX_SEAL_INTERVAL_MS": "500",
        "FBX_PAGE_ORIGIN": f"https://{DOMAIN}",
        "FBX_EXCHANGE_IMAGE": f"registry.example.test/fbx-exchange@{DIGEST}",
        "FBX_MINIO_IMAGE": f"registry.example.test/fbx-minio@{DIGEST}",
        "FBX_CHRONY_IMAGE": f"registry.example.test/fbx-chrony@{DIGEST}",
        "FBX_FRONT_IMAGE": f"registry.example.test/fbx-front@{DIGEST}",
        "FBX_PRIMARY_BUCKET": "fbx-pilot-records-primary-688090942172-us-east-1-an",
        "FBX_BACKUP_BUCKET": "fbx-pilot-records-backup-688090942172-us-west-2-an",
        "FBX_PRIMARY_REGION": "us-east-1",
        "FBX_BACKUP_REGION": "us-west-2",
        "FBX_PRIMARY_ACCOUNT_ID": "688090942172",
        "FBX_BACKUP_ACCOUNT_ID": "688090942172",
        "DOCKER_CONFIG": str(secrets.parent / "docker"),
        **PHASES[phase],
    }


def model(deploy, env):
    args = ["docker", "compose", "-p", "fbx"]
    for name in ORDER:
        args += ["-f", name]
    r = subprocess.run([*args, "config", "--format", "json"], cwd=deploy, env=env, capture_output=True, text=True,
                       timeout=120, check=False)
    if r.returncode != 0:
        return None, r.stderr.strip()[-600:]
    return json.loads(r.stdout), None


def networks(service):
    return set((service.get("networks") or {}).keys())


def published(service):
    return [(p.get("host_ip", ""), str(p.get("published", "")), str(p.get("target"))) for p in service.get("ports") or []]


def kratos_without_dev(m):
    services = m["services"]
    if "kratos" not in services:
        return ["the stack has no kratos service"]
    problems = []
    command = services["kratos"].get("command") or []
    if "--dev" in command:
        problems.append(f"kratos runs with --dev: {command}")
    configs = [command[i + 1] for i, w in enumerate(command[:-1]) if w == "--config"]
    if configs != ["/etc/kratos/kratos.yml", SMTP_FILE]:
        problems.append(f"kratos reads --config {configs}, not the pilot file then {SMTP_FILE}")
    if "mailpit" in services:
        problems.append("mailpit runs in the pilot stack")
    if "mailpit" in (services["kratos"].get("depends_on") or {}):
        problems.append("kratos waits for mailpit")
    mounts = {v.get("target"): v for v in services["kratos"].get("volumes") or []}
    smtp = mounts.get(SMTP_FILE)
    if smtp is None or not smtp.get("read_only") or not str(smtp.get("source", "")).endswith("/kratos.smtp.yml"):
        problems.append(f"kratos does not mount the secrets' kratos.smtp.yml read-only at {SMTP_FILE}")
    for name, service in services.items():
        if name != "kratos" and SMTP_FILE in {v.get("target") for v in service.get("volumes") or []}:
            problems.append(f"{name} also mounts the SMTP file")
    return problems


def exchange_keeps_identity(m):
    exchange = m["services"]["exchange"]
    env = exchange.get("environment") or {}
    problems = [f"exchange lacks {k}" for k in IDENTITY_SETTINGS if k not in env]
    if env.get("FBX_PAGE_ORIGIN") not in (None, f"https://{DOMAIN}"):
        problems.append(f"FBX_PAGE_ORIGIN is {env.get('FBX_PAGE_ORIGIN')}, not https://{DOMAIN}")
    if "kratos" not in (exchange.get("depends_on") or {}):
        problems.append("exchange does not wait for kratos")
    targets = {v.get("target") for v in exchange.get("volumes") or []}
    for target in ("/run/fbx-secrets/csrf_key", "/run/fbx-invites"):
        if target not in targets:
            problems.append(f"exchange does not mount {target}")
    return problems


def net_on_identity_admin(m):
    services = m["services"]
    problems = []
    if networks(services["net"]) != {"default", "clock", "identity-admin"}:
        problems.append(f"net joins {sorted(networks(services['net']))}, not clock, default and identity-admin")
    if services["exchange"].get("network_mode") != "service:net":
        problems.append("exchange does not share net's network namespace")
    for name, service in services.items():
        ports = published(service)
        if name == "net":
            if sorted(ports) != [("", "443", "8443"), ("", "80", "8000")]:
                problems.append(f"net publishes {ports}, not 80 and 443 alone")
        elif ports:
            problems.append(f"{name} publishes {ports}")
    return problems


def kratos_alone_reaches_mail_out(m):
    nets = m.get("networks") or {}
    if "mail-out" not in nets:
        return ["the stack has no mail-out network"]
    problems = []
    if nets["mail-out"].get("internal"):
        problems.append("mail-out is internal, so Kratos cannot reach SES")
    joined = sorted(n for n, s in m["services"].items() if "mail-out" in networks(s))
    if joined != ["kratos"]:
        problems.append(f"mail-out is joined by {joined}, not kratos alone")
    if "kratos" in m["services"]:
        for net in networks(m["services"]["kratos"]) - {"mail-out"}:
            if not nets.get(net, {}).get("internal"):
                problems.append(f"kratos also joins {net}, which is not internal")
    return problems


def phase_from_host_env(models):
    problems = []
    for phase, m in models.items():
        want = PHASES[phase]
        for service, keys in (("exchange", ["FBX_ENVIRONMENT", "FBX_BACKUP_POSITION", "FBX_RETENTION_DAYS"]),
                              ("install", ["FBX_ENVIRONMENT", "FBX_RETENTION_DAYS"])):
            env = m["services"][service].get("environment") or {}
            for key in keys:
                if env.get(key) != want[key]:
                    problems.append(f"{phase}: {service} {key} is {env.get(key)}, not {want[key]} from host.env")
            if env.get("FBX_BUCKET") != want["FBX_RECORDS_BUCKET"]:
                problems.append(f"{phase}: {service} FBX_BUCKET is {env.get('FBX_BUCKET')}, not FBX_RECORDS_BUCKET's {want['FBX_RECORDS_BUCKET']}")
    return problems


def archive_expiry_per_phase(models):
    days = test_expiry_days()
    if days is None:
        return [f"{STACK} holds no single test_expiry_days, the test bucket's lifecycle expiry"]
    if not re.search(r"(?ms)^\s*expiration \{\s*days = local\.test_expiry_days\s*\}", STACK.read_text()):
        return [f"the test bucket's lifecycle expiry in {STACK} is not local.test_expiry_days"]
    problems = []
    for phase, m in models.items():
        env = m["services"]["exchange"].get("environment") or {}
        if phase == "production":
            if "FBX_ARCHIVE_EXPIRY_DAYS" in env:
                problems.append(f"production: exchange has FBX_ARCHIVE_EXPIRY_DAYS={env['FBX_ARCHIVE_EXPIRY_DAYS']!r}; production must not carry it")
        elif env.get("FBX_ARCHIVE_EXPIRY_DAYS") != days:
            problems.append(f"{phase}: exchange FBX_ARCHIVE_EXPIRY_DAYS is {env.get('FBX_ARCHIVE_EXPIRY_DAYS')}, not {days}, stack.tf's test_expiry_days")
    return problems


def every_service_logs_to_the_journal(models):
    problems = []
    for phase, m in models.items():
        for name, service in sorted(m["services"].items()):
            if service.get("logging") != LOGGING:
                problems.append(f"{phase}: {name} logs with {service.get('logging')}, not {LOGGING}")
    return problems


def journal_is_persistent_and_bounded():
    if not JOURNALD.is_file():
        return [f"{JOURNALD.relative_to(ROOT)} does not exist"]
    problems = []
    if JOURNALD.read_text() != JOURNALD_WANT:
        problems.append(f"{JOURNALD.name} holds {JOURNALD.read_text()!r}, not {JOURNALD_WANT!r}")
    common = yaml.safe_load((AWS / "ansible" / "pilot-common.yml").read_text())
    if not any(t.get("ansible.builtin.import_tasks") == "pilot-journald.yml" for t in common):
        problems.append("pilot-common.yml does not import pilot-journald.yml")
    tasks_file = AWS / "ansible" / "pilot-journald.yml"
    tasks = yaml.safe_load(tasks_file.read_text()) if tasks_file.is_file() else []
    copies = [t for t in tasks if (t.get("ansible.builtin.copy") or {}).get("dest") == JOURNALD_DEST]
    if len(copies) != 1:
        problems.append(f"pilot-journald.yml has {len(copies)} tasks writing {JOURNALD_DEST}, not one")
    else:
        task = copies[0]
        if task["ansible.builtin.copy"].get("src") != "{{ aws }}/journald.host.conf" or task["ansible.builtin.copy"].get("mode") != "0644":
            problems.append(f"the journald task copies {task['ansible.builtin.copy']}, not {{{{ aws }}}}/journald.host.conf mode 0644")
        if task.get("notify") != JOURNALD_HANDLER["name"]:
            problems.append(f"the journald task notifies {task.get('notify')!r}, not {JOURNALD_HANDLER['name']!r}")
    for playbook in ("pilot.yml", "verifier.yml"):
        handlers = yaml.safe_load((AWS / "ansible" / playbook).read_text())[0].get("handlers", [])
        if [h for h in handlers if h.get("name") == JOURNALD_HANDLER["name"]] != [JOURNALD_HANDLER]:
            problems.append(f"{playbook} has no handler that restarts systemd-journald alone")
    return problems


def unit_merges_in_order():
    problems = []
    files = shipped()
    for key, names in unit_files().items():
        if names != ORDER:
            problems.append(f"{key} merges {names}, not {ORDER}")
    for key in ("ExecStart", "ExecStop"):
        if key not in unit_files():
            problems.append(f"the unit has no {key}")
    for name in ORDER:
        if name not in files:
            problems.append(f"pilot.yml does not ship {name}")
        elif not files[name].is_file():
            problems.append(f"pilot.yml ships {name} from {files[name]}, which does not exist")
    return problems


def main():
    for tool in ("docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    r = subprocess.run(["docker", "compose", "version"], capture_output=True, text=True, timeout=60, check=False)
    if r.returncode != 0:
        fail("docker compose is required")
    check("1.5", "pilot_unit_merges_the_six_files_in_order", unit_merges_in_order())
    check("1.9", "pilot_journal_is_persistent_and_bounded", journal_is_persistent_and_bounded())
    files = shipped()
    models = {}
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        deploy, secrets, invites = tmp / "deploy", tmp / "state" / "secrets", tmp / "invites"
        deploy.mkdir()
        invites.mkdir()
        (tmp / "docker").mkdir()
        made = subprocess.run([str(DEPLOY / "make-secrets.sh"), str(secrets)], capture_output=True, text=True,
                              timeout=120, check=False)
        if made.returncode != 0:
            fail(f"make-secrets.sh exited {made.returncode}: {made.stderr[-400:]}")
        for dest, src in files.items():
            if src.is_file():
                shutil.copy(src, deploy / dest)
        missing = [n for n in ORDER if not (deploy / n).is_file()]
        error = f"the play does not ship {missing}" if missing else None
        for phase in PHASES:
            if error is None:
                models[phase], error = model(deploy, host_env(secrets, invites, phase))
    if error is not None:
        for number, name in (("1.1", "pilot_stack_runs_kratos_without_dev_or_mailpit"),
                             ("1.2", "pilot_exchange_keeps_identity_and_invite_settings"),
                             ("1.3", "pilot_net_joins_identity_admin_and_no_kratos_port_is_published"),
                             ("1.4", "pilot_kratos_alone_reaches_mail_out"),
                             ("1.6", "pilot_phase_settings_come_from_host_env"),
                             ("1.7", "pilot_certification_exchange_has_the_test_bucket_expiry_and_production_none"),
                             ("1.8", "pilot_every_service_logs_to_the_host_journal")):
            check(number, name, [f"the six files do not merge: {error}"])
    else:
        m = models["certification"]
        check("1.1", "pilot_stack_runs_kratos_without_dev_or_mailpit", kratos_without_dev(m))
        check("1.2", "pilot_exchange_keeps_identity_and_invite_settings", exchange_keeps_identity(m))
        check("1.3", "pilot_net_joins_identity_admin_and_no_kratos_port_is_published", net_on_identity_admin(m))
        check("1.4", "pilot_kratos_alone_reaches_mail_out", kratos_alone_reaches_mail_out(m))
        check("1.6", "pilot_phase_settings_come_from_host_env", phase_from_host_env(models))
        check("1.7", "pilot_certification_exchange_has_the_test_bucket_expiry_and_production_none",
              archive_expiry_per_phase(models))
        check("1.8", "pilot_every_service_logs_to_the_host_journal", every_service_logs_to_the_journal(models))
    failed = 0
    for number, name, problems in sorted(results):
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
