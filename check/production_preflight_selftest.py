import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PREFLIGHT = "deploy/aws/production-preflight.py"
COPIED = (PREFLIGHT, "deploy/aws/age-recipients.py", "deploy/aws/terraform/production/hosts.tf")
ITEMS = [f"P{n}" for n in range(1, 12)]
GUARD = (
    "  tasks:\n"
    "    - name: The #496 metadata guard, a stand-in for the real task\n"
    "      ansible.builtin.command:\n"
    "        argv: [iptables, -I, DOCKER-USER, \"!\", -i, fbx-default, -d, 169.254.169.254/32, -j, DROP]\n"
)
ACCOUNT = "111122223333"
PILOT = "688090942172"
MANAGEMENT = "361248982964"
BECH32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
GENERATOR = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)
LINE = re.compile(r"^(PASS|FAIL) (P[0-9]+) ")


def polymod(values):
    chk = 1
    for value in values:
        top = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ value
        for i in range(5):
            chk ^= GENERATOR[i] if ((top >> i) & 1) else 0
    return chk


def age_recipient(payload):
    values = [BECH32.index(c) for c in payload]
    check = polymod([ord(c) >> 5 for c in "age"] + [0] + [ord(c) & 31 for c in "age"] + values + [0] * 6) ^ 1
    return "age1" + payload + "".join(BECH32[(check >> 5 * (5 - i)) & 31] for i in range(6))


PRODUCTION_RECIPIENT = age_recipient("p" * 52)
PILOT_RECIPIENT = age_recipient("q" * 52)


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True)


def control(base):
    repo = base / "repo"
    for name in COPIED:
        source = ROOT / name
        if not source.is_file():
            continue
        (repo / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, repo / name)
    shutil.copytree(ROOT / "deploy/aws/ansible", repo / "deploy/aws/ansible")
    play = repo / "deploy/aws/ansible/pilot.yml"
    text = play.read_text()
    if "  tasks:\n" in text:
        play.write_text(text.replace("  tasks:\n", GUARD, 1))
    git(repo, "init", "-q")
    git(repo, "add", "-A")
    git(repo, "-c", "user.name=check", "-c", "user.email=check@example.invalid", "commit", "-q", "--allow-empty", "-m", "copy")
    config = base / "config"
    config.mkdir(mode=0o700)
    (config / "production-account-id").write_text(f"{ACCOUNT}\n")
    tfvars = config / "production.tfvars.json"
    tfvars.write_text(json.dumps({"alert_email": "alerts@example.invalid", "budget_usd": "80", "exchange_ami": "ami-0123456789abcdef0", "production_domain": "exchange.example.test"}) + "\n")
    tfvars.chmod(0o600)
    (config / "production-ssh.pub").write_text("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIProductionProductionProductionProductionPro owner\n")
    (config / "try-host-ssh.pub").write_text("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPilotPilotPilotPilotPilotPilotPilotPilotPilotPi owner\n")
    (config / "production-operator-cidr").write_text("203.0.113.7/32\n")
    (config / "production-recovery-recipients").write_text(f"# the owner, production\n{PRODUCTION_RECIPIENT}\n")
    (config / "pilot-recovery-recipients").write_text(f"# the owner, pilot\n{PILOT_RECIPIENT}\n")
    return repo, config


def run(repo, config, caller):
    script = repo / PREFLIGHT
    if not script.is_file():
        return 127, f"{PREFLIGHT} does not exist"
    r = subprocess.run([sys.executable, "-I", str(script), str(config), caller], capture_output=True, text=True, timeout=60)
    return r.returncode, r.stdout + r.stderr


def judged(out):
    passed, failed = set(), set()
    for line in out.splitlines():
        m = LINE.match(line)
        if m:
            (passed if m.group(1) == "PASS" else failed).add(m.group(2))
    return passed, failed


def edit_phase(repo, old, new):
    path = repo / "deploy/aws/ansible/pilot-phase.yml"
    text = path.read_text()
    if old not in text:
        raise SystemExit(f"FAIL: the plant {old!r} is not in pilot-phase.yml; the selftest is stale")
    path.write_text(text.replace(old, new))
    git(repo, "-c", "user.name=check", "-c", "user.email=check@example.invalid", "commit", "-q", "-am", "plant")


def edit(repo, name, old, new):
    path = repo / name
    text = path.read_text()
    if old not in text:
        raise SystemExit(f"FAIL: the plant {old!r} is not in {name}; the selftest is stale")
    path.write_text(text.replace(old, new, 1))
    git(repo, "-c", "user.name=check", "-c", "user.email=check@example.invalid", "commit", "-q", "-am", "plant")


HOSTS = "deploy/aws/terraform/production/hosts.tf"
PLAY = "deploy/aws/ansible/pilot.yml"


def tfvars(config, change):
    path = config / "production.tfvars.json"
    data = json.loads(path.read_text())
    change(data)
    path.write_text(json.dumps(data) + "\n")


def drop(name):
    return lambda repo, config: (config / name).unlink()


def write(name, text, mode=None):
    def plant(repo, config):
        (config / name).write_text(text)
        if mode is not None:
            (config / name).chmod(mode)
    return plant


PROD_PHASE = "production: { environment: production, retention_days: 2557, backup_position: verifier, records_bucket: \"{{ primary_bucket }}\" }"
PROD_EXCHANGE = '      production: ""'

PLANTS = [
    ("P1", "no production account file", drop("production-account-id"), ACCOUNT, {"P1", "P2", "P3"}),
    ("P1", "an account id of eleven digits", write("production-account-id", "11112222333\n"), ACCOUNT, {"P1", "P2", "P3"}),
    ("P2", "the pilot account as production", write("production-account-id", f"{PILOT}\n"), PILOT, {"P2"}),
    ("P2", "the management account as production", write("production-account-id", f"{MANAGEMENT}\n"), MANAGEMENT, {"P2"}),
    ("P3", "pilot credentials", None, PILOT, {"P3"}),
    ("P3", "management credentials", None, MANAGEMENT, {"P3"}),
    ("P4", "no tfvars", drop("production.tfvars.json"), ACCOUNT, {"P4", "P5"}),
    ("P4", "a tfvars file group readable", lambda r, c: (c / "production.tfvars.json").chmod(0o640), ACCOUNT, {"P4"}),
    ("P4", "a tfvars file that is not JSON", write("production.tfvars.json", "alert_email = \"x\"\n", 0o600), ACCOUNT, {"P4", "P5"}),
    ("P4", "a tfvars list", write("production.tfvars.json", "[]\n", 0o600), ACCOUNT, {"P4", "P5"}),
    ("P4", "an unknown key", lambda r, c: tfvars(c, lambda d: d.update(phase="certification")), ACCOUNT, {"P4"}),
    ("P4", "the account in the tfvars", lambda r, c: tfvars(c, lambda d: d.update(production_account=PILOT)), ACCOUNT, {"P4"}),
    ("P4", "no alert_email", lambda r, c: tfvars(c, lambda d: d.pop("alert_email")), ACCOUNT, {"P4"}),
    ("P4", "no exchange_ami", lambda r, c: tfvars(c, lambda d: d.pop("exchange_ami")), ACCOUNT, {"P4"}),
    ("P5", "no production_domain", lambda r, c: tfvars(c, lambda d: d.pop("production_domain")), ACCOUNT, {"P4", "P5"}),
    ("P5", "the pilot's origin", lambda r, c: tfvars(c, lambda d: d.update(production_domain="pilot.fbatchex.com")), ACCOUNT, {"P5"}),
    ("P5", "a name under the pilot's origin", lambda r, c: tfvars(c, lambda d: d.update(production_domain="api.pilot.fbatchex.com")), ACCOUNT, {"P5"}),
    ("P5", "the certification host", lambda r, c: tfvars(c, lambda d: d.update(production_domain="cert.fbatchex.com")), ACCOUNT, {"P5"}),
    ("P5", "a staging origin", lambda r, c: tfvars(c, lambda d: d.update(production_domain="stg-exchange.jamatxt.com")), ACCOUNT, {"P5"}),
    ("P5", "an origin that is not a host name", lambda r, c: tfvars(c, lambda d: d.update(production_domain="https://exchange.example.test/")), ACCOUNT, {"P5"}),
    ("P6", "no SSH key", drop("production-ssh.pub"), ACCOUNT, {"P6"}),
    ("P6", "a malformed SSH key", write("production-ssh.pub", "not a key\n"), ACCOUNT, {"P6"}),
    ("P6", "the pilot's SSH key", lambda r, c: shutil.copy2(c / "try-host-ssh.pub", c / "production-ssh.pub"), ACCOUNT, {"P6"}),
    ("P7", "no operator address", drop("production-operator-cidr"), ACCOUNT, {"P7"}),
    ("P7", "a /24", write("production-operator-cidr", "203.0.113.0/24\n"), ACCOUNT, {"P7"}),
    ("P7", "an address with no prefix", write("production-operator-cidr", "203.0.113.7\n"), ACCOUNT, {"P7"}),
    ("P8", "no recipients", drop("production-recovery-recipients"), ACCOUNT, {"P8"}),
    ("P8", "an invalid recipient", write("production-recovery-recipients", PRODUCTION_RECIPIENT[:-1] + "q\n"), ACCOUNT, {"P8"}),
    ("P8", "a recipient shared with the pilot", write("production-recovery-recipients", f"{PRODUCTION_RECIPIENT}\n{PILOT_RECIPIENT}\n"), ACCOUNT, {"P8"}),
    ("P9", "backup position primary", lambda r, c: edit_phase(r, "backup_position: verifier", "backup_position: primary"), ACCOUNT, {"P9"}),
    ("P9", "retention one day", lambda r, c: edit_phase(r, "production: { environment: production, retention_days: 2557", "production: { environment: production, retention_days: 1"), ACCOUNT, {"P9"}),
    ("P9", "the certification environment", lambda r, c: edit_phase(r, "production: { environment: production,", "production: { environment: certification,"), ACCOUNT, {"P9"}),
    ("P9", "the expiring test bucket", lambda r, c: edit_phase(r, 'backup_position: verifier, records_bucket: "{{ primary_bucket }}"', 'backup_position: verifier, records_bucket: "{{ test_bucket }}"'), ACCOUNT, {"P9"}),
    ("P9", "an archive expiry in production", lambda r, c: edit_phase(r, PROD_EXCHANGE, '      production: "FBX_ARCHIVE_EXPIRY_DAYS=2\\n"'), ACCOUNT, {"P9"}),
    ("P9", "host.env not taking the backup position", lambda r, c: edit_phase(r, "FBX_BACKUP_POSITION={{ phases[phase].backup_position }}", "FBX_BACKUP_POSITION=primary"), ACCOUNT, {"P9"}),
    ("P9", "no production phase", lambda r, c: edit_phase(r, PROD_PHASE, ""), ACCOUNT, {"P9"}),
    ("P11", "hop limit 2 without the #496 guard", lambda r, c: edit(r, PLAY, GUARD, "  tasks:\n"), ACCOUNT, {"P11"}),
    ("P11", "a guard that drops nothing", lambda r, c: edit(r, PLAY, "-j, DROP]", "-j, ACCEPT]"), ACCOUNT, {"P11"}),
    ("P11", "an exchange hop limit of 3", lambda r, c: edit(r, HOSTS, "exchange_metadata_hops = 2", "exchange_metadata_hops = 3"), ACCOUNT, {"P11"}),
    ("P11", "a verifier hop limit of 2", lambda r, c: edit(r, HOSTS, "verifier_metadata_hops = 1", "verifier_metadata_hops = 2"), ACCOUNT, {"P11"}),
    ("P11", "no exchange hop limit in hosts.tf", lambda r, c: edit(r, HOSTS, "exchange_metadata_hops = 2", "exchange_hops = 2"), ACCOUNT, {"P11"}),
    ("P10", "an untracked file", lambda r, c: (r / "stray").write_text("x\n"), ACCOUNT, {"P10"}),
    ("P10", "a changed file", lambda r, c: (r / "deploy/aws/age-recipients.py").write_text((r / "deploy/aws/age-recipients.py").read_text() + "\n"), ACCOUNT, {"P10"}),
]


def main():
    problems = []
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp) / "control"
        base.mkdir()
        repo, config = control(base)
        rc, out = run(repo, config, ACCOUNT)
        passed, failed = judged(out)
        if rc != 0 or failed or passed != set(ITEMS):
            problems.append(f"the valid control exited {rc} with PASS {sorted(passed)} and FAIL {sorted(failed)}, not 0 with every item {ITEMS} passing: {out[-800:]}")
        for number, (item, what, plant, caller, expected) in enumerate(PLANTS):
            base = Path(tmp) / f"plant-{number}"
            base.mkdir()
            repo, config = control(base)
            if plant is not None:
                plant(repo, config)
            rc, out = run(repo, config, caller)
            passed, failed = judged(out)
            if rc != 1 or failed != expected or passed | failed != set(ITEMS):
                problems.append(f"{item} {what}: exited {rc} with FAIL {sorted(failed)}, not 1 with FAIL {sorted(expected)} and every other item passing: {out[-600:]}")
            if "alerts@example.invalid" in out:
                problems.append(f"{item} {what}: printed the owner's alert address")
        base = Path(tmp) / "hop-one"
        base.mkdir()
        repo, config = control(base)
        edit(repo, PLAY, GUARD, "  tasks:\n")
        edit(repo, HOSTS, "exchange_metadata_hops = 2", "exchange_metadata_hops = 1")
        rc, out = run(repo, config, ACCOUNT)
        passed, failed = judged(out)
        if rc != 0 or failed:
            problems.append(f"an exchange hop limit of 1 with no #496 guard exited {rc} with FAIL {sorted(failed)}, not 0: hop limit 1 needs no guard: {out[-600:]}")
    name = "the_production_preflight_fails_closed_on_each_wrong_item"
    if problems:
        for p in problems:
            print(f"FAIL PF.1 {name}: {p}")
        sys.exit(1)
    print(f"PASS PF.1 {name}: a valid control passes {', '.join(ITEMS)}; each of {len(PLANTS)} planted wrong settings, one at a time, exits 1 naming its item (an account file that cannot be read also fails P2 and P3, a tfvars file that cannot be read also fails P5), hop limit 1 passes P11 with no #496 guard, and the owner's address is never printed")


if __name__ == "__main__":
    main()
