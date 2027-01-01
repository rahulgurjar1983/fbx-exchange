import ipaddress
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
         "compose.pilot-identity.yaml", "compose.backup.yaml", "compose.pilot-backup.yaml"]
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
DOCKER_POOLS = [ipaddress.ip_network(f"172.{n}.0.0/16") for n in range(17, 32)] + [ipaddress.ip_network("192.168.0.0/16")]
VPC = ipaddress.ip_network("172.31.0.0/16")
CHRONY = AWS / "chrony.host.conf"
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
        "FBX_POSTGRES_IMAGE": f"registry.example.test/fbx-postgres@{DIGEST}",
        "FBX_DATABASE_BACKUP_BUCKET": "fbx-pilot-database-backup-688090942172-us-west-2-an",
        "FBX_DATABASE_BACKUP_REGION": "us-west-2",
        "FBX_DATABASE_BACKUP_ENDPOINT": "s3.us-west-2.amazonaws.com",
        "FBX_PRIMARY_BUCKET": "fbx-pilot-records-primary-688090942172-us-east-1-an",
        "FBX_BACKUP_BUCKET": "fbx-pilot-records-backup-688090942172-us-west-2-an",
        "FBX_PRIMARY_REGION": "us-east-1",
        "FBX_BACKUP_REGION": "us-west-2",
        "FBX_PRIMARY_ACCOUNT_ID": "688090942172",
        "FBX_BACKUP_ACCOUNT_ID": "688090942172",
        "DOCKER_CONFIG": str(secrets.parent / "docker"),
        **PHASES[phase],
    }


def model(deploy, env, files=None):
    args = ["docker", "compose", "-p", "fbx"]
    for name in files or ORDER:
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


def postgres_archives_its_wal_from_the_registry_image(m):
    problems = []
    pg = m["services"].get("postgres", {})
    if pg.get("image") != f"registry.example.test/fbx-postgres@{DIGEST}":
        problems.append(f"postgres runs {pg.get('image')}, not FBX_POSTGRES_IMAGE")
    if pg.get("build"):
        problems.append("postgres would be built on the host")
    command = " ".join(pg.get("command") or [])
    for want in ("archive_mode=on", "archive_command=pgbackrest archive-push %p", "archive_timeout=60"):
        if want not in command:
            problems.append(f"postgres runs without {want}")
    env = pg.get("environment") or {}
    want = {"PGBACKREST_REPO1_S3_BUCKET": "fbx-pilot-database-backup-688090942172-us-west-2-an", "PGBACKREST_REPO1_S3_REGION": "us-west-2",
            "PGBACKREST_REPO1_S3_ENDPOINT": "s3.us-west-2.amazonaws.com", "PGBACKREST_REPO1_CIPHER_TYPE": "aes-256-cbc",
            "PGBACKREST_REPO1_S3_KEY_TYPE": "auto"}
    for key, value in want.items():
        if env.get(key) != value:
            problems.append(f"postgres has {key}={env.get(key)!r}, not {value!r}")
    return problems


def postgres_verifies_s3_against_the_system_bundle(m):
    problems = []
    env = m["services"].get("postgres", {}).get("environment") or {}
    for key in ("PGBACKREST_REPO1_STORAGE_CA_FILE", "PGBACKREST_REPO1_S3_CA_FILE"):
        if key in env:
            problems.append(f"the pilot sets {key}={env[key]!r}, a test CA; it must verify against the system bundle")
    if env.get("PGBACKREST_REPO1_STORAGE_VERIFY_TLS", "y") not in ("y", "true"):
        problems.append(f"the pilot sets PGBACKREST_REPO1_STORAGE_VERIFY_TLS={env['PGBACKREST_REPO1_STORAGE_VERIFY_TLS']!r}, so it does not verify S3's certificate")
    dockerfile = (DEPLOY / "postgres" / "Dockerfile").read_text()
    installs = [ln.strip() for ln in dockerfile.splitlines() if "apt-snapshot" in ln]
    if not any("ca-certificates" in ln for ln in installs):
        problems.append("deploy/postgres/Dockerfile installs no ca-certificates, so pgBackRest has no system CA bundle to verify S3 with")
    return problems


TERMS_WORD = "$FBX_TERMS_COMPOSE"


def unit_merges_in_order():
    problems = []
    files = shipped()
    for key, names in unit_files().items():
        if names != ORDER:
            problems.append(f"{key} merges {names}, not {ORDER}")
    for line in (AWS / "fbx-pilot.service").read_text().splitlines():
        key, _, value = line.partition("=")
        if key in ("ExecStart", "ExecStop"):
            words = value.split()
            verb = ["up", "-d", "--no-build", "--remove-orphans"] if key == "ExecStart" else ["down"]
            if words[-len(verb) - 1:] != [TERMS_WORD, *verb]:
                problems.append(f"{key} does not end its files with {TERMS_WORD} before {' '.join(verb)}, so the terms overlay cannot follow the host's file: {value}")
    for key in ("ExecStart", "ExecStop"):
        if key not in unit_files():
            problems.append(f"the unit has no {key}")
    for name in ORDER:
        if name not in files:
            problems.append(f"pilot.yml does not ship {name}")
        elif not files[name].is_file():
            problems.append(f"pilot.yml ships {name} from {files[name]}, which does not exist")
    return problems


def file_list(words):
    words = words.split()
    return [words[i + 1] for i, w in enumerate(words) if w == "-f" and i + 1 < len(words)]


def host_stacks():
    pilot = unit_files().get("ExecStart", [])
    unit = yaml.safe_load((AWS / "ansible" / "pilot-unit.yml").read_text())
    custody = [t for t in unit if t.get("name") == "The custody overlay in the stack's unit"]
    custody = file_list(custody[0]["vars"]["custody_files"]) if len(custody) == 1 else []
    phase = (AWS / "ansible" / "pilot-phase.yml").read_text()
    terms = re.findall(r"FBX_TERMS_COMPOSE=\{\{ '(-f [^']+)' if", phase)
    terms = file_list(terms[0]) if len(terms) == 1 else []
    tried = []
    for line in (AWS / "fbx-try.service").read_text().splitlines():
        key, _, value = line.partition("=")
        if key == "ExecStart":
            tried = file_list(value)
    stacks = {"pilot": pilot, "pilot with custody": custody, "pilot with terms": pilot + terms,
              "pilot with custody and terms": custody + terms, "try host": tried}
    problems = [f"no file list for the {name} stack" for name, files in stacks.items() if not files]
    if not terms:
        problems.append("pilot-phase.yml names no terms overlay in FBX_TERMS_COMPOSE")
    return stacks, problems


def chrony_ranges():
    return [ipaddress.ip_network(l.split()[1]) for l in CHRONY.read_text().splitlines() if l.startswith("cmdallow ") and len(l.split()) == 2]


def own_subnets(name, m):
    problems = []
    nets = {}
    for key, net in (m.get("networks") or {}).items():
        subnets = [c.get("subnet") for c in (net.get("ipam") or {}).get("config") or [] if c.get("subnet")]
        if len(subnets) != 1:
            problems.append(f"{name}: network {key} has {subnets or 'no'} subnet, not one of its own")
            continue
        nets[key] = ipaddress.ip_network(subnets[0])
    keys = sorted(nets)
    for i, a in enumerate(keys):
        for b in keys[i + 1:]:
            if nets[a].overlaps(nets[b]):
                problems.append(f"{name}: networks {a} {nets[a]} and {b} {nets[b]} overlap")
        for pool in [*DOCKER_POOLS, VPC]:
            if nets[a].overlaps(pool):
                problems.append(f"{name}: network {a} {nets[a]} is inside {pool}, which Docker's default pools or the VPC hold, so another network can take it first")
    net = (m.get("services") or {}).get("net")
    if net is None:
        problems.append(f"{name}: the stack has no net service, through which the exchange reads the host's chrony")
        return problems
    allowed = chrony_ranges()
    for key in sorted(networks(net)):
        if key in nets and not (m["networks"][key].get("internal")) and not any(nets[key].subnet_of(r) for r in allowed):
            problems.append(f"{name}: net reaches the host through {key} {nets[key]}, from which {CHRONY.name} takes no commands, so the exchange cannot read the clock")
    return problems


def every_network_has_its_own_subnet(deploy, env):
    stacks, problems = host_stacks()
    custody_env = {**env, "FBX_PRIVATE_IP": "172.31.33.120", "FBX_CUSTODY_LEAF_KEYS": "0" * 64, "FBX_OPERATOR_LEAF_KEYS": "1" * 64}
    for name, files in stacks.items():
        if not files:
            continue
        m, error = model(deploy, custody_env if "custody" in name else env, files)
        if error is not None:
            problems.append(f"{name}: {files} do not merge: {error}")
            continue
        problems += own_subnets(name, m)
    return problems


def compressed_snapshots_from_host_env(deploy, env, name="FBX_COMPRESSED_SNAPSHOTS"):
    problems = []
    for setting, want in ((None, None), ("true", "true"), ("false", "false")):
        given = dict(env) if setting is None else {**env, name: setting}
        m, error = model(deploy, given)
        if error is not None:
            problems.append(f"the eight files do not merge with {name}={setting}: {error}")
            continue
        got = ((m.get("services") or {}).get("exchange", {}).get("environment") or {}).get(name)
        if got != want:
            problems.append(f"host.env {name}={setting} gives the exchange {got}, not {want}")
    return problems


def front_takes_the_page_image_alone(deploy, env):
    problems = []
    page = f"registry.example.test/fbx-front@sha256:{'1' * 64}"
    for files, overrides in ((["compose.yaml", "compose.cert.yaml"], [{"FBX_FRONT_IMAGE": page}]),
                             (ORDER, [{"FBX_FRONT_IMAGE": page}, {"FBX_PAGE_IMAGE": page}])):
        before, error = model(deploy, env, files)
        if error:
            problems.append(error)
            continue
        services = before["services"]
        net = services["net"]["image"]
        if not re.fullmatch(r"debian:trixie-slim@sha256:[0-9a-f]{64}", net):
            problems.append(f"net uses {net} instead of a pinned Debian base")
        for override in overrides:
            after, error = model(deploy, {**env, **override}, files)
            if error:
                problems.append(error)
                continue
            updated = after["services"]
            moved = sorted(n for n in services.keys() | updated.keys() if services.get(n) != updated.get(n))
            if moved != ["front"] or updated["front"]["image"] != page:
                problems.append(f"changing {next(iter(override))} changes {moved}, want only front on {page}")
    unit = (AWS / "fbx-pilot.service").read_text().splitlines()
    if "EnvironmentFile=-/opt/fbx/page.env" not in unit or unit.index("EnvironmentFile=-/opt/fbx/page.env") < unit.index("EnvironmentFile=/opt/fbx/host.env"):
        problems.append("fbx-pilot.service does not read /opt/fbx/page.env, optional and after host.env, so a restart would drop a page release")
    return problems


def main():
    for tool in ("docker", "openssl"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    r = subprocess.run(["docker", "compose", "version"], capture_output=True, text=True, timeout=60, check=False)
    if r.returncode != 0:
        fail("docker compose is required")
    check("1.5", "pilot_unit_merges_the_eight_files_in_order", unit_merges_in_order())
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
        check("1.9", "pilot_exchange_takes_compressed_snapshots_from_host_env_and_none_without_it",
              compressed_snapshots_from_host_env(deploy, host_env(secrets, invites, "certification")) if not missing else [f"the play does not ship {missing}"])
        check("1.12", "pilot_exchange_takes_pruned_snapshots_from_host_env_and_none_without_it",
              compressed_snapshots_from_host_env(deploy, host_env(secrets, invites, "certification"), "FBX_PRUNED_SNAPSHOTS")
              if not missing else [f"the play does not ship {missing}"])
        check("1.12a", "pilot_exchange_takes_format3_switch_from_host_env_and_none_without_it",
              compressed_snapshots_from_host_env(deploy, host_env(secrets, invites, "certification"), "FBX_FORMAT3_SWITCH")
              if not missing else [f"the play does not ship {missing}"])
        check("1.12b", "pilot_exchange_takes_format2_step_from_host_env_and_none_without_it",
              compressed_snapshots_from_host_env(deploy, host_env(secrets, invites, "certification"), "FBX_FORMAT2_STEP")
              if not missing else [f"the play does not ship {missing}"])
        check("1.13", "pilot_front_alone_takes_a_page_release_image_and_the_unit_reads_it",
              front_takes_the_page_image_alone(deploy, host_env(secrets, invites, "certification")) if not missing else [f"the play does not ship {missing}"])
        check("1.10", "every_host_stack_network_has_its_own_subnet_outside_dockers_pools_and_chrony_takes_nets",
              every_network_has_its_own_subnet(deploy, host_env(secrets, invites, "certification")) if not missing else [f"the play does not ship {missing}"])
    if error is not None:
        for number, name in (("1.1", "pilot_stack_runs_kratos_without_dev_or_mailpit"),
                             ("1.2", "pilot_exchange_keeps_identity_and_invite_settings"),
                             ("1.3", "pilot_net_joins_identity_admin_and_no_kratos_port_is_published"),
                             ("1.4", "pilot_kratos_alone_reaches_mail_out"),
                             ("1.6", "pilot_phase_settings_come_from_host_env"),
                             ("1.7", "pilot_certification_exchange_has_the_test_bucket_expiry_and_production_none"),
                             ("1.8", "pilot_postgres_archives_its_wal_from_the_registry_image")):
            check(number, name, [f"the files do not merge: {error}"])
    else:
        m = models["certification"]
        check("1.1", "pilot_stack_runs_kratos_without_dev_or_mailpit", kratos_without_dev(m))
        check("1.2", "pilot_exchange_keeps_identity_and_invite_settings", exchange_keeps_identity(m))
        check("1.3", "pilot_net_joins_identity_admin_and_no_kratos_port_is_published", net_on_identity_admin(m))
        check("1.4", "pilot_kratos_alone_reaches_mail_out", kratos_alone_reaches_mail_out(m))
        check("1.6", "pilot_phase_settings_come_from_host_env", phase_from_host_env(models))
        check("1.7", "pilot_certification_exchange_has_the_test_bucket_expiry_and_production_none",
              archive_expiry_per_phase(models))
        check("1.8", "pilot_postgres_archives_its_wal_from_the_registry_image", postgres_archives_its_wal_from_the_registry_image(m))
        check("1.11", "pilot_postgres_verifies_s3_against_the_system_bundle_and_sets_no_test_ca", postgres_verifies_s3_against_the_system_bundle(m))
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
