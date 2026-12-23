import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PREFLIGHT = "deploy/aws/production-preflight.py"
COPIED = (PREFLIGHT, "deploy/aws/age-recipients.py", "deploy/aws/terraform/production/hosts.tf", ".gitignore")
ITEMS = [f"P{n}" for n in range(1, 13)]
ACCOUNT = "111122223333"
PILOT = "688090942172"
MANAGEMENT = "361248982964"
BECH32 = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
GENERATOR = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)
LINE = re.compile(r"^(PASS|FAIL) (P[0-9]+) ")
HOSTS = "deploy/aws/terraform/production/hosts.tf"
PLAY = "deploy/aws/ansible/pilot.yml"
MODULE = "deploy/aws/terraform/production"
RULE = (
    "    - name: The #496 metadata rule, a stand-in for the real task\n"
    "      ansible.builtin.iptables:\n"
    "        chain: DOCKER-USER\n"
    "        in_interface: \"!fbx-default\"\n"
    "        destination: 169.254.169.254/32\n"
    "        jump: DROP\n"
)
SAVE = (
    "    - name: The #496 metadata rule survives a reboot, a stand-in\n"
    "      community.general.iptables_state:\n"
    "        state: saved\n"
    "        path: /etc/iptables/rules.v4\n"
)
VERIFY = (
    "    - name: \"The #496 metadata guard holds on every Docker network but the exempt one\"\n"
    "      ansible.builtin.command:\n"
    "        argv: [/opt/fbx/deploy/imds-guard-check.sh]\n"
    "      changed_when: false\n"
)
GUARD = RULE + SAVE + VERIFY
SSO_ROLE = "AWSReservedSSO_ProductionAdmin_0123456789abcdef"
SSO_ARN = f"arn:aws:sts::{ACCOUNT}:assumed-role/{SSO_ROLE}/owner"
FAKE_AWS = r'''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
d = Path(os.environ["FAKE_AWS_DIR"])
args = sys.argv[1:]
with open(d / "calls.log", "a") as f:
    f.write(" ".join(args) + "\n")
def answer(name):
    error = d / (name + ".error")
    if error.exists():
        sys.stderr.write(error.read_text())
        sys.exit(254)
    sys.stdout.write((d / (name + ".json")).read_text())
    sys.exit(0)
if args == ["sts", "get-caller-identity", "--output", "json"]:
    answer("sts")
if args == ["iam", "list-roles", "--output", "json"]:
    answer("list-roles")
if args == ["organizations", "describe-organization", "--output", "json"]:
    answer("organization")
if len(args) == 6 and args[:3] == ["iam", "get-role", "--role-name"] and args[4:] == ["--output", "json"]:
    roles = {r["RoleName"]: r for r in json.loads((d / "list-roles.json").read_text())["Roles"]}
    if args[3] in roles:
        print(json.dumps({"Role": roles[args[3]]}))
        sys.exit(0)
    sys.stderr.write("An error occurred (NoSuchEntity) when calling the GetRole operation: The role cannot be found.\n")
    sys.exit(254)
sys.stderr.write("the stand-in aws has no answer for: " + " ".join(args) + "\n")
sys.exit(255)
'''
NOT_IN_ORG = "An error occurred (AWSOrganizationsNotInUseException) when calling the DescribeOrganization operation: Your account is not a member of an organization.\n"


def trust(*statements):
    return {"Version": "2012-10-17", "Statement": list(statements)}


def allow(principal, condition=None):
    s = {"Effect": "Allow", "Principal": principal, "Action": "sts:AssumeRole"}
    if condition:
        s["Condition"] = condition
    return s


def role(name, document):
    return {"RoleName": name, "Arn": f"arn:aws:iam::{ACCOUNT}:role/{name}", "AssumeRolePolicyDocument": document}


GOOD_ROLES = [
    role(SSO_ROLE, trust({"Effect": "Allow", "Principal": {"Federated": f"arn:aws:iam::{ACCOUNT}:saml-provider/AWSSSO_0123456789abcdef_DO_NOT_DELETE"}, "Action": ["sts:AssumeRoleWithSAML", "sts:TagSession"]})),
    role("AWSServiceRoleForSupport", trust(allow({"Service": "support.amazonaws.com"}))),
    role("fbx-production-writer", trust(allow({"Service": "ec2.amazonaws.com"}))),
    role("fbx-production-operator", trust(allow({"AWS": f"arn:aws:iam::{ACCOUNT}:root"}, {"Bool": {"aws:MultiFactorAuthPresent": "true"}}))),
]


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


def commit(repo):
    git(repo, "-c", "user.name=check", "-c", "user.email=check@example.invalid", "commit", "-q", "-am", "plant")


def control(base):
    repo = base / "repo"
    for name in COPIED:
        source = ROOT / name
        if not source.is_file():
            continue
        (repo / name).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, repo / name)
    shutil.copytree(ROOT / "deploy/aws/ansible", repo / "deploy/aws/ansible")
    play = repo / PLAY
    text = play.read_text()
    if "  tasks:\n" in text:
        play.write_text(text.replace("  tasks:\n", "  tasks:\n" + GUARD, 1))
    (repo / MODULE / ".terraform").mkdir(parents=True, exist_ok=True)
    (repo / MODULE / ".terraform" / "terraform.tfstate").write_text("{}\n")
    git(repo, "init", "-q")
    git(repo, "add", "-A")
    git(repo, "-c", "user.name=check", "-c", "user.email=check@example.invalid", "commit", "-q", "--allow-empty", "-m", "copy")
    config = base / "config"
    config.mkdir(mode=0o700)
    (config / "production-account-id").write_text(f"{ACCOUNT}\n")
    tfvars = config / "production.tfvars.json"
    tfvars.write_text(json.dumps({"budget_email": "budget@example.invalid", "budget_usd": "80", "exchange_ami": "ami-0123456789abcdef0",
                                  "production_domain": "exchange.example.test", "alert_subscription": None}) + "\n")
    tfvars.chmod(0o600)
    (config / "production-ssh.pub").write_text("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIProductionProductionProductionProductionPro owner\n")
    (config / "try-host-ssh.pub").write_text("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPilotPilotPilotPilotPilotPilotPilotPilotPilotPi owner\n")
    (config / "production-operator-cidr").write_text("203.0.113.7/32\n")
    (config / "production-recovery-recipients").write_text(f"# the owner, production\n{PRODUCTION_RECIPIENT}\n")
    (config / "pilot-recovery-recipients").write_text(f"# the owner, pilot\n{PILOT_RECIPIENT}\n")
    aws = base / "aws"
    aws.mkdir()
    (aws / "sts.json").write_text(json.dumps({"UserId": "AROAEXAMPLE:owner", "Account": ACCOUNT, "Arn": SSO_ARN}))
    (aws / "list-roles.json").write_text(json.dumps({"Roles": GOOD_ROLES}))
    (aws / "organization.error").write_text(NOT_IN_ORG)
    (aws / "calls.log").write_text("")
    bin_dir = base / "bin"
    bin_dir.mkdir()
    (bin_dir / "aws").write_text(FAKE_AWS)
    (bin_dir / "aws").chmod(0o755)
    return repo, config


def run(repo, config, caller):
    script = repo / PREFLIGHT
    if not script.is_file():
        return 127, f"{PREFLIGHT} does not exist"
    base = config.parent
    env = dict(os.environ, PATH=f"{base / 'bin'}:{os.environ.get('PATH', '')}", FAKE_AWS_DIR=str(base / "aws"))
    r = subprocess.run([sys.executable, "-I", str(script), str(config), caller], capture_output=True, text=True, timeout=60, env=env)
    return r.returncode, r.stdout + r.stderr


def judged(out):
    passed, failed = set(), set()
    for line in out.splitlines():
        m = LINE.match(line)
        if m:
            (passed if m.group(1) == "PASS" else failed).add(m.group(2))
    return passed, failed


def edit(repo, name, old, new):
    path = repo / name
    text = path.read_text()
    if old not in text:
        raise SystemExit(f"FAIL: the plant {old!r} is not in {name}; the selftest is stale")
    path.write_text(text.replace(old, new, 1))
    commit(repo)


def edit_phase(repo, old, new):
    edit(repo, "deploy/aws/ansible/pilot-phase.yml", old, new)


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


def unreadable(name):
    def plant(repo, config):
        (config / name).unlink()
        (config / name).mkdir()
    return plant


def aws_answer(name, value):
    def plant(repo, config):
        d = config.parent / "aws"
        for old in (d / f"{name}.json", d / f"{name}.error"):
            if old.exists():
                old.unlink()
        if isinstance(value, str):
            (d / f"{name}.error").write_text(value)
        else:
            (d / f"{name}.json").write_text(json.dumps(value))
    return plant


def both(*plants):
    def plant(repo, config):
        for p in plants:
            p(repo, config)
    return plant


ORG = {"Organization": {"Id": "o-example", "MasterAccountId": MANAGEMENT, "FeatureSet": "ALL"}}
SIGNOFF = "production-organization-signoff.json"
GOOD_SIGNOFF = json.dumps({"management_account": MANAGEMENT, "restricted_by": "an SCP denying sts:AssumeRole into production and organizations:CloseAccount; OrganizationAccountAccessRole deleted", "accepted": "2026-12-23"})
OAAR = role("OrganizationAccountAccessRole", trust(allow({"AWS": f"arn:aws:iam::{MANAGEMENT}:root"})))

PROD_PHASE = "production: { environment: production, retention_days: 2557, backup_position: verifier, records_bucket: \"{{ primary_bucket }}\" }"
PROD_EXCHANGE = '      production: ""'

PLANTS = [
    ("P1", "no production account file", drop("production-account-id"), ACCOUNT, {"P1", "P2", "P3", "P12"}),
    ("P1", "an account id of eleven digits", write("production-account-id", "11112222333\n"), ACCOUNT, {"P1", "P2", "P3", "P12"}),
    ("P2", "the pilot account as production", write("production-account-id", f"{PILOT}\n"), PILOT, {"P2", "P12"}),
    ("P2", "the management account as production", write("production-account-id", f"{MANAGEMENT}\n"), MANAGEMENT, {"P2", "P12"}),
    ("P3", "pilot credentials", None, PILOT, {"P3"}),
    ("P3", "management credentials", None, MANAGEMENT, {"P3"}),
    ("P4", "no tfvars", drop("production.tfvars.json"), ACCOUNT, {"P4", "P5"}),
    ("P4", "a tfvars file group readable", lambda r, c: (c / "production.tfvars.json").chmod(0o640), ACCOUNT, {"P4"}),
    ("P4", "a tfvars file that is not JSON", write("production.tfvars.json", "budget_email = \"x\"\n", 0o600), ACCOUNT, {"P4", "P5"}),
    ("P4", "a tfvars list", write("production.tfvars.json", "[]\n", 0o600), ACCOUNT, {"P4", "P5"}),
    ("P4", "an unknown key", lambda r, c: tfvars(c, lambda d: d.update(phase="certification")), ACCOUNT, {"P4"}),
    ("P4", "the account in the tfvars", lambda r, c: tfvars(c, lambda d: d.update(production_account=PILOT)), ACCOUNT, {"P4"}),
    ("P4", "an operator address in the tfvars", lambda r, c: tfvars(c, lambda d: d.update(operator_cidr="0.0.0.0/0")), ACCOUNT, {"P4"}),
    ("P4", "a primary region in the tfvars", lambda r, c: tfvars(c, lambda d: d.update(primary_region="eu-west-1")), ACCOUNT, {"P4"}),
    ("P4", "an instance type in the tfvars", lambda r, c: tfvars(c, lambda d: d.update(exchange_instance_type="t4g.small")), ACCOUNT, {"P4"}),
    ("P4", "the old alert_email key", lambda r, c: tfvars(c, lambda d: d.update(alert_email="owner@example.invalid")), ACCOUNT, {"P4"}),
    ("P4", "no budget_email", lambda r, c: tfvars(c, lambda d: d.pop("budget_email")), ACCOUNT, {"P4"}),
    ("P4", "no exchange_ami", lambda r, c: tfvars(c, lambda d: d.pop("exchange_ami")), ACCOUNT, {"P4"}),
    ("P4", "no alert_subscription", lambda r, c: tfvars(c, lambda d: d.pop("alert_subscription")), ACCOUNT, {"P4"}),
    ("P4", "an email alert subscription", lambda r, c: tfvars(c, lambda d: d.update(alert_subscription={"protocol": "email", "endpoint": "owner@example.invalid"})), ACCOUNT, {"P4"}),
    ("P4", "an alert subscription with no endpoint", lambda r, c: tfvars(c, lambda d: d.update(alert_subscription={"protocol": "https"})), ACCOUNT, {"P4"}),
    ("P5", "no production_domain", lambda r, c: tfvars(c, lambda d: d.pop("production_domain")), ACCOUNT, {"P4", "P5"}),
    ("P5", "the pilot's origin", lambda r, c: tfvars(c, lambda d: d.update(production_domain="pilot.fbatchex.com")), ACCOUNT, {"P5"}),
    ("P5", "a name under the pilot's origin", lambda r, c: tfvars(c, lambda d: d.update(production_domain="api.pilot.fbatchex.com")), ACCOUNT, {"P5"}),
    ("P5", "the certification host", lambda r, c: tfvars(c, lambda d: d.update(production_domain="cert.fbatchex.com")), ACCOUNT, {"P5"}),
    ("P5", "a staging origin", lambda r, c: tfvars(c, lambda d: d.update(production_domain="stg-exchange.jamatxt.com")), ACCOUNT, {"P5"}),
    ("P5", "an origin that is not a host name", lambda r, c: tfvars(c, lambda d: d.update(production_domain="https://exchange.example.test/")), ACCOUNT, {"P5"}),
    ("P6", "no SSH key", drop("production-ssh.pub"), ACCOUNT, {"P6"}),
    ("P6", "a malformed SSH key", write("production-ssh.pub", "not a key\n"), ACCOUNT, {"P6"}),
    ("P6", "the pilot's SSH key", lambda r, c: shutil.copy2(c / "try-host-ssh.pub", c / "production-ssh.pub"), ACCOUNT, {"P6"}),
    ("P6", "no pilot key to compare with", drop("try-host-ssh.pub"), ACCOUNT, {"P6"}),
    ("P6", "a pilot key that cannot be read", unreadable("try-host-ssh.pub"), ACCOUNT, {"P6"}),
    ("P7", "no operator address", drop("production-operator-cidr"), ACCOUNT, {"P7"}),
    ("P7", "a /24", write("production-operator-cidr", "203.0.113.0/24\n"), ACCOUNT, {"P7"}),
    ("P7", "an address with no prefix", write("production-operator-cidr", "203.0.113.7\n"), ACCOUNT, {"P7"}),
    ("P8", "no recipients", drop("production-recovery-recipients"), ACCOUNT, {"P8"}),
    ("P8", "an invalid recipient", write("production-recovery-recipients", PRODUCTION_RECIPIENT[:-1] + "q\n"), ACCOUNT, {"P8"}),
    ("P8", "a recipient shared with the pilot", write("production-recovery-recipients", f"{PRODUCTION_RECIPIENT}\n{PILOT_RECIPIENT}\n"), ACCOUNT, {"P8"}),
    ("P8", "no pilot recipients to compare with", drop("pilot-recovery-recipients"), ACCOUNT, {"P8"}),
    ("P8", "pilot recipients that cannot be read", unreadable("pilot-recovery-recipients"), ACCOUNT, {"P8"}),
    ("P9", "backup position primary", lambda r, c: edit_phase(r, "backup_position: verifier", "backup_position: primary"), ACCOUNT, {"P9"}),
    ("P9", "retention one day", lambda r, c: edit_phase(r, "production: { environment: production, retention_days: 2557", "production: { environment: production, retention_days: 1"), ACCOUNT, {"P9"}),
    ("P9", "the certification environment", lambda r, c: edit_phase(r, "production: { environment: production,", "production: { environment: certification,"), ACCOUNT, {"P9"}),
    ("P9", "the expiring test bucket", lambda r, c: edit_phase(r, 'backup_position: verifier, records_bucket: "{{ primary_bucket }}"', 'backup_position: verifier, records_bucket: "{{ test_bucket }}"'), ACCOUNT, {"P9"}),
    ("P9", "an archive expiry in production", lambda r, c: edit_phase(r, PROD_EXCHANGE, '      production: "FBX_ARCHIVE_EXPIRY_DAYS=2\\n"'), ACCOUNT, {"P9"}),
    ("P9", "host.env not taking the backup position", lambda r, c: edit_phase(r, "FBX_BACKUP_POSITION={{ phases[phase].backup_position }}", "FBX_BACKUP_POSITION=primary"), ACCOUNT, {"P9"}),
    ("P9", "no production phase", lambda r, c: edit_phase(r, PROD_PHASE, ""), ACCOUNT, {"P9"}),
    ("P10", "an untracked file", lambda r, c: (r / "stray").write_text("x\n"), ACCOUNT, {"P10"}),
    ("P10", "a changed file", lambda r, c: (r / "deploy/aws/age-recipients.py").write_text((r / "deploy/aws/age-recipients.py").read_text() + "\n"), ACCOUNT, {"P10"}),
    ("P10", "an ignored terraform.tfvars in the module", lambda r, c: (r / MODULE / "terraform.tfvars").write_text('operator_cidr = "0.0.0.0/0"\n'), ACCOUNT, {"P10"}),
    ("P10", "an ignored plan in the module", lambda r, c: (r / MODULE / "x.plan").write_text("plan\n"), ACCOUNT, {"P10"}),
    ("P11", "hop limit 2 without the #496 guard", lambda r, c: edit(r, PLAY, GUARD, ""), ACCOUNT, {"P11"}),
    ("P11", "a debug task carrying the words", lambda r, c: edit(r, PLAY, RULE, "    - name: DOCKER-USER 169.254.169.254 DROP\n      ansible.builtin.debug:\n        msg: iptables -I DOCKER-USER -d 169.254.169.254/32 -j DROP\n"), ACCOUNT, {"P11"}),
    ("P11", "the rule with when false", lambda r, c: edit(r, PLAY, "        jump: DROP\n", "        jump: DROP\n      when: false\n"), ACCOUNT, {"P11"}),
    ("P11", "the rule for certification only", lambda r, c: edit(r, PLAY, "        jump: DROP\n", "        jump: DROP\n      when: phase == 'certification'\n"), ACCOUNT, {"P11"}),
    ("P11", "the rule in check mode", lambda r, c: edit(r, PLAY, "        jump: DROP\n", "        jump: DROP\n      check_mode: true\n"), ACCOUNT, {"P11"}),
    ("P11", "the rule with its errors ignored", lambda r, c: edit(r, PLAY, "        jump: DROP\n", "        jump: DROP\n      ignore_errors: true\n"), ACCOUNT, {"P11"}),
    ("P11", "a check-only command", lambda r, c: edit(r, PLAY, RULE, "    - name: The #496 metadata rule is there\n      ansible.builtin.command:\n        argv: [iptables, -C, DOCKER-USER, -d, 169.254.169.254/32, -j, DROP]\n      failed_when: false\n"), ACCOUNT, {"P11"}),
    ("P11", "a rule on docker0 alone", lambda r, c: edit(r, PLAY, '        in_interface: "!fbx-default"\n', "        in_interface: docker0\n"), ACCOUNT, {"P11"}),
    ("P11", "a rule that accepts", lambda r, c: edit(r, PLAY, "        jump: DROP\n", "        jump: ACCEPT\n"), ACCOUNT, {"P11"}),
    ("P11", "a rule that is removed", lambda r, c: edit(r, PLAY, "        jump: DROP\n", "        jump: DROP\n        state: absent\n"), ACCOUNT, {"P11"}),
    ("P11", "a rule for another address", lambda r, c: edit(r, PLAY, "        destination: 169.254.169.254/32\n", "        destination: 169.254.169.253/32\n"), ACCOUNT, {"P11"}),
    ("P11", "a rule that is not persisted", lambda r, c: edit(r, PLAY, SAVE, ""), ACCOUNT, {"P11"}),
    ("P11", "no host-side verification", lambda r, c: edit(r, PLAY, VERIFY, ""), ACCOUNT, {"P11"}),
    ("P11", "verification before the rule", lambda r, c: edit(r, PLAY, GUARD, VERIFY + RULE + SAVE), ACCOUNT, {"P11"}),
    ("P11", "the rule inside a block with when false", lambda r, c: edit(r, PLAY, RULE, "    - name: A block\n      when: false\n      block:\n" + "".join("    " + line + "\n" for line in RULE.splitlines())), ACCOUNT, {"P11"}),
    ("P11", "an exchange hop limit of 3", lambda r, c: edit(r, HOSTS, "exchange_metadata_hops = 2", "exchange_metadata_hops = 3"), ACCOUNT, {"P11"}),
    ("P11", "a verifier hop limit of 2", lambda r, c: edit(r, HOSTS, "verifier_metadata_hops = 1", "verifier_metadata_hops = 2"), ACCOUNT, {"P11"}),
    ("P11", "no exchange hop limit in hosts.tf", lambda r, c: edit(r, HOSTS, "exchange_metadata_hops = 2", "exchange_hops = 2"), ACCOUNT, {"P11"}),
    ("P12", "an OrganizationAccountAccessRole session", both(aws_answer("sts", {"Account": ACCOUNT, "Arn": f"arn:aws:sts::{ACCOUNT}:assumed-role/OrganizationAccountAccessRole/build"}),
                                                           aws_answer("list-roles", {"Roles": GOOD_ROLES + [OAAR]})), ACCOUNT, {"P12"}),
    ("P12", "a caller role trusting the management account", aws_answer("list-roles", {"Roles": [role(SSO_ROLE, trust(allow({"AWS": f"arn:aws:iam::{MANAGEMENT}:root"})))] + GOOD_ROLES[1:]}), ACCOUNT, {"P12"}),
    ("P12", "a caller ARN in another account", aws_answer("sts", {"Account": ACCOUNT, "Arn": f"arn:aws:sts::{MANAGEMENT}:assumed-role/{SSO_ROLE}/owner"}), ACCOUNT, {"P12"}),
    ("P12", "OrganizationAccountAccessRole present", aws_answer("list-roles", {"Roles": GOOD_ROLES + [OAAR]}), ACCOUNT, {"P12"}),
    ("P12", "a role trusting everyone", aws_answer("list-roles", {"Roles": GOOD_ROLES + [role("open", trust(allow({"AWS": "*"})))]}), ACCOUNT, {"P12"}),
    ("P12", "a role trusting a bare outside account", aws_answer("list-roles", {"Roles": GOOD_ROLES + [role("bare", trust(allow({"AWS": PILOT})))]}), ACCOUNT, {"P12"}),
    ("P12", "a role trusting another account's identity provider", aws_answer("list-roles", {"Roles": GOOD_ROLES + [role("fed", trust(allow({"Federated": f"arn:aws:iam::{MANAGEMENT}:saml-provider/x"})))]}), ACCOUNT, {"P12"}),
    ("P12", "roles that cannot be listed", aws_answer("list-roles", "An error occurred (AccessDenied) when calling the ListRoles operation\n"), ACCOUNT, {"P12"}),
    ("P12", "membership with no sign-off", aws_answer("organization", ORG), ACCOUNT, {"P12"}),
    ("P12", "a sign-off naming another management account", both(aws_answer("organization", ORG), write(SIGNOFF, GOOD_SIGNOFF.replace(MANAGEMENT, PILOT))), ACCOUNT, {"P12"}),
    ("P12", "a sign-off with no restriction", both(aws_answer("organization", ORG), write(SIGNOFF, json.dumps({"management_account": MANAGEMENT, "restricted_by": "", "accepted": "2026-12-23"}))), ACCOUNT, {"P12"}),
    ("P12", "an organization that cannot be read", aws_answer("organization", "An error occurred (AccessDeniedException) when calling the DescribeOrganization operation\n"), ACCOUNT, {"P12"}),
]

PASSES = [
    ("an exchange hop limit of 1 with no #496 guard", lambda r, c: (edit(r, PLAY, GUARD, ""), edit(r, HOSTS, "exchange_metadata_hops = 2", "exchange_metadata_hops = 1"))),
    ("the rule limited to the production phase", lambda r, c: edit(r, PLAY, "        jump: DROP\n", "        jump: DROP\n      when: phase == 'production'\n")),
    ("membership with the owner's sign-off", both(aws_answer("organization", ORG), write(SIGNOFF, GOOD_SIGNOFF))),
    ("an IAM user as the caller", aws_answer("sts", {"Account": ACCOUNT, "Arn": f"arn:aws:iam::{ACCOUNT}:user/owner"})),
]


def allowed_calls(log):
    calls = [line for line in log.read_text().splitlines() if line]
    shapes = (("sts", "get-caller-identity"), ("iam", "list-roles"), ("iam", "get-role"), ("organizations", "describe-organization"))
    return [c for c in calls if tuple(c.split()[:2]) not in shapes]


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
        stray = allowed_calls(base / "aws" / "calls.log")
        if stray:
            problems.append(f"the preflight made aws calls other than the four read-only ones: {stray}")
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
            if "budget@example.invalid" in out or "owner@example.invalid" in out:
                problems.append(f"{item} {what}: printed an owner address")
        for number, (what, plant) in enumerate(PASSES):
            base = Path(tmp) / f"pass-{number}"
            base.mkdir()
            repo, config = control(base)
            plant(repo, config)
            rc, out = run(repo, config, ACCOUNT)
            passed, failed = judged(out)
            if rc != 0 or failed:
                problems.append(f"{what} exited {rc} with FAIL {sorted(failed)}, not 0: {out[-600:]}")
    name = "the_production_preflight_fails_closed_on_each_wrong_item"
    if problems:
        for p in problems:
            print(f"FAIL PF.1 {name}: {p}")
        sys.exit(1)
    print(f"PASS PF.1 {name}: a valid control passes {', '.join(ITEMS)} and makes only read-only aws calls; each of {len(PLANTS)} planted wrong settings, one at a time, exits 1 naming its item (an account file that cannot be read also fails P2, P3 and P12, a tfvars file that cannot be read also fails P5); {len(PASSES)} allowed variants pass ({'; '.join(w for w, _ in PASSES)}); no owner address is printed")


if __name__ == "__main__":
    main()
