import ipaddress
import json
import re
import stat
import subprocess
import sys
from pathlib import Path

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
MODULE = "deploy/aws/terraform/production"
PILOT_ACCOUNT = "688090942172"
MANAGEMENT_ACCOUNT = "361248982964"
PILOT_DOMAIN = "pilot.fbatchex.com"
CERT_DOMAIN = "cert.fbatchex.com"
REQUIRED = {"budget_email", "budget_usd", "exchange_ami", "production_domain", "alert_subscription"}
OPTIONAL = {"verifier_host", "verifier_ami", "alarms_armed"}
SUBSCRIPTION_PROTOCOLS = {"https", "sqs", "lambda"}
HOSTNAME = re.compile(r"^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$")
SSH_KEY = re.compile(r"^(ssh-ed25519|ssh-rsa|ecdsa-sha2-nistp256|ecdsa-sha2-nistp384|ecdsa-sha2-nistp521) [A-Za-z0-9+/]+={0,3}( [^\n]*)?$")
PRODUCTION_PHASE = {"environment": "production", "retention_days": 2557, "backup_position": "verifier", "records_bucket": "{{ primary_bucket }}"}
HOST_ENV_LINES = (
    "FBX_ENVIRONMENT={{ phases[phase].environment }}",
    "FBX_RETENTION_DAYS={{ phases[phase].retention_days }}",
    "FBX_BACKUP_POSITION={{ phases[phase].backup_position }}",
    "FBX_RECORDS_BUCKET={{ phases[phase].records_bucket }}",
)
BLANK = re.compile(r"\s*(#.*)?$")
METADATA = {"169.254.169.254", "169.254.169.254/32"}
VERIFY_TASK = "The #496 metadata guard holds on every Docker network but the exempt one"
DISABLING = ("check_mode", "ignore_errors", "failed_when")
SIGNOFF = "production-organization-signoff.json"

results = []


def item(number, name, problem):
    results.append((number, name, problem))


def read(path):
    try:
        return path.read_text()
    except OSError as e:
        return None if isinstance(e, FileNotFoundError) else ""


def comparison(path):
    try:
        return path.read_text(), None
    except FileNotFoundError:
        return None, f"{path.name} does not exist, so there is nothing to compare with"
    except OSError as e:
        return None, f"{path.name} cannot be read ({e.strerror}), so there is nothing to compare with"


def account_items(config, caller):
    text = read(config / "production-account-id")
    account = (text or "").strip()
    if text is None:
        item("P1", "the_production_account_is_named", f"{config}/production-account-id does not exist")
    elif not re.fullmatch(r"[0-9]{12}", account):
        item("P1", "the_production_account_is_named", f"{config}/production-account-id holds no twelve-digit account ID")
    else:
        item("P1", "the_production_account_is_named", None)
    if not re.fullmatch(r"[0-9]{12}", account):
        item("P2", "production_is_neither_the_pilot_nor_the_management_account", "there is no production account to judge")
        item("P3", "the_credentials_are_the_production_accounts", "there is no production account to compare the credentials with")
        return None
    if account in (PILOT_ACCOUNT, MANAGEMENT_ACCOUNT):
        item("P2", "production_is_neither_the_pilot_nor_the_management_account", "the production account is the pilot's or the management account; their credentials must never reach production")
    else:
        item("P2", "production_is_neither_the_pilot_nor_the_management_account", None)
    item("P3", "the_credentials_are_the_production_accounts", None if caller == account else "these credentials are another account's, not the production account's")
    return None if account in (PILOT_ACCOUNT, MANAGEMENT_ACCOUNT) else account


def subscription_problem(value):
    if value is None:
        return None
    if not isinstance(value, dict) or set(value) != {"protocol", "endpoint"}:
        return "alert_subscription is neither null nor an object of exactly protocol and endpoint"
    if value["protocol"] not in SUBSCRIPTION_PROTOCOLS or not isinstance(value["endpoint"], str) or not value["endpoint"]:
        return "alert_subscription must be one https, sqs or lambda endpoint for the agent (slice 28); email is refused, so the owner is never the first page"
    return None


def tfvars_items(config):
    path = config / "production.tfvars.json"
    data = None
    problem = None
    try:
        mode = path.stat().st_mode
        text = path.read_text()
    except FileNotFoundError:
        problem = f"{path} does not exist"
    except OSError as e:
        problem = f"{path} is unreadable: {e.strerror}"
    else:
        if mode & (stat.S_IRWXG | stat.S_IRWXO):
            problem = f"{path} is readable or writable by group or others; chmod 0600, it holds the owner's address"
        try:
            data = json.loads(text)
        except json.JSONDecodeError:
            problem = problem or f"{path} is not JSON"
        if data is not None and not isinstance(data, dict):
            problem = problem or f"{path} is not a JSON object"
            data = None
        if isinstance(data, dict) and problem is None:
            unknown = sorted(set(data) - REQUIRED - OPTIONAL)
            missing = sorted(REQUIRED - set(data))
            if unknown:
                problem = f"{path} sets {unknown}, which production-tf.sh sets itself, the module pins, or the module does not take"
            elif missing:
                problem = f"{path} lacks {missing}"
            else:
                problem = subscription_problem(data["alert_subscription"])
    item("P4", "the_owners_tfvars_are_owner_only_and_complete", problem)
    domain = data.get("production_domain") if isinstance(data, dict) else None
    if not isinstance(domain, str):
        item("P5", "the_origin_is_productions_own", "there is no production_domain to judge")
    elif not HOSTNAME.fullmatch(domain):
        item("P5", "the_origin_is_productions_own", f"production_domain {domain!r} is not a lower-case host name")
    elif domain in (PILOT_DOMAIN, CERT_DOMAIN) or domain.endswith("." + PILOT_DOMAIN) or domain.endswith("." + CERT_DOMAIN) or domain.startswith("stg-"):
        item("P5", "the_origin_is_productions_own", f"production_domain {domain!r} is the pilot's, under it, the certification host's, or a staging name")
    else:
        item("P5", "the_origin_is_productions_own", None)


def ssh_item(config):
    text = read(config / "production-ssh.pub")
    pilot, unreadable = comparison(config / "try-host-ssh.pub")
    lines = (text or "").splitlines()
    if text is None:
        problem = f"{config}/production-ssh.pub does not exist"
    elif len(lines) != 1 or not SSH_KEY.fullmatch(lines[0]):
        problem = f"{config}/production-ssh.pub is not one OpenSSH public key line"
    elif unreadable:
        problem = f"the pilot's {unreadable}"
    elif pilot.split()[:2] == lines[0].split()[:2]:
        problem = "production-ssh.pub is the pilot's try-host-ssh.pub; production has its own operator key"
    else:
        problem = None
    item("P6", "the_operator_key_is_productions_own", problem)


def cidr_item(config):
    text = read(config / "production-operator-cidr")
    value = (text or "").strip()
    problem = None
    if text is None:
        problem = f"{config}/production-operator-cidr does not exist"
    else:
        try:
            net = ipaddress.ip_network(value, strict=True)
            if net.version != 4 or net.prefixlen != 32 or not value.endswith("/32"):
                problem = "production-operator-cidr is not one IPv4 address as a /32"
        except ValueError:
            problem = "production-operator-cidr is not one IPv4 address as a /32"
    item("P7", "ssh_is_open_to_one_operator_address", problem)


def recipients(text):
    return [ln.strip() for ln in (text or "").splitlines() if not BLANK.fullmatch(ln)]


def recipients_item(config):
    path = config / "production-recovery-recipients"
    text = read(path)
    pilot, unreadable = comparison(config / "pilot-recovery-recipients")
    problem = None
    if text is None:
        problem = f"{path} does not exist"
    else:
        r = subprocess.run([sys.executable, "-I", str(HERE / "age-recipients.py"), str(path)], capture_output=True, text=True, timeout=30)
        if r.returncode != 0:
            problem = (r.stdout + r.stderr).strip().removeprefix("FAIL: ")
        elif unreadable:
            problem = f"the pilot's {unreadable}"
        else:
            shared = sorted(set(recipients(text)) & set(recipients(pilot)))
            if shared:
                problem = f"production-recovery-recipients shares {len(shared)} key(s) with pilot-recovery-recipients; production's sealed secrets need their own"
    item("P8", "the_sealing_recipients_are_productions_own", problem)


def task_vars(tasks, dest):
    for task in tasks:
        body = task.get("ansible.builtin.copy") if isinstance(task, dict) else None
        if isinstance(body, dict) and body.get("dest") == dest:
            return body, (task.get("vars") or {}).get("phases")
    return None, None


def phase_item():
    path = ROOT / "deploy/aws/ansible/pilot-phase.yml"
    problem = None
    try:
        tasks = yaml.safe_load(path.read_text())
    except (OSError, yaml.YAMLError) as e:
        tasks, problem = None, f"{path} is unreadable: {e}"
    if tasks is not None:
        host, phases = task_vars(tasks, "/opt/fbx/host.env")
        exchange, exchange_phases = task_vars(tasks, "/opt/fbx/phase-exchange.env")
        content = str((host or {}).get("content", ""))
        if not isinstance(phases, dict) or phases.get("production") != PRODUCTION_PHASE:
            problem = f"the production phase in pilot-phase.yml is {phases.get('production') if isinstance(phases, dict) else None!r}, not {PRODUCTION_PHASE!r}"
        elif any(line not in content.splitlines() for line in HOST_ENV_LINES):
            problem = "host.env does not take FBX_ENVIRONMENT, FBX_RETENTION_DAYS, FBX_BACKUP_POSITION and FBX_RECORDS_BUCKET from the phase"
        elif exchange is None or not isinstance(exchange_phases, dict) or exchange_phases.get("production") != "":
            problem = "the production phase's exchange settings are not empty; production sets no archive expiry"
    item("P9", "the_production_phase_is_verifier_backed_and_never_expires", problem)


def clean_item():
    r = subprocess.run(["git", "-C", str(ROOT), "status", "--porcelain"], capture_output=True, text=True, timeout=60)
    ignored = subprocess.run(["git", "-C", str(ROOT), "status", "--porcelain", "--ignored", "--untracked-files=all", "--", MODULE], capture_output=True, text=True, timeout=60)
    hidden = [line[3:] for line in ignored.stdout.splitlines() if line.startswith("!! ") and not line[3:].startswith(f"{MODULE}/.terraform/")]
    if r.returncode != 0 or ignored.returncode != 0:
        problem = f"git status failed: {(r.stderr + ignored.stderr).strip()}"
    elif r.stdout.strip():
        problem = f"the checkout has {len(r.stdout.splitlines())} changed or untracked path(s); production applies a clean commit"
    elif hidden:
        problem = f"the module folder holds files git ignores, which Terraform may load by itself: {hidden}"
    else:
        problem = None
    item("P10", "the_checkout_is_a_clean_commit", problem)


def walk(items, inherited, seen, base):
    found = []
    for task in items or []:
        if not isinstance(task, dict):
            continue
        conditions = inherited + [task] if any(k in task for k in ("when",) + DISABLING) else inherited
        name = task.get("ansible.builtin.import_tasks") or task.get("ansible.builtin.include_tasks")
        if isinstance(name, str):
            path = base / name
            if path not in seen:
                seen.add(path)
                found += walk(yaml.safe_load(path.read_text()) or [], conditions, seen, base)
            continue
        if any(k in task for k in ("block", "rescue", "always")):
            for key in ("block", "rescue", "always"):
                found += walk(task.get(key), conditions, seen, base)
            continue
        found.append((task, conditions))
    return found


def production_play():
    play = ROOT / "deploy/aws/ansible/pilot.yml"
    plays = yaml.safe_load(play.read_text()) or []
    tasks = [t for p in plays if isinstance(p, dict) and p.get("hosts") == "pilot" for t in (p.get("tasks") or [])]
    return walk(tasks, [], {play}, play.parent)


def disabled(task, conditions):
    for holder in conditions + [task]:
        if any(holder.get(k) not in (None, False) for k in DISABLING):
            return True
        when = holder.get("when")
        if when is not None and when != "phase == 'production'":
            return True
    return False


def module_args(task, names):
    for name in names:
        if name in task and isinstance(task[name], dict):
            return task[name]
    return None


def guard_problem(tasks):
    rule = save = verify = None
    for index, (task, conditions) in enumerate(tasks):
        args = module_args(task, ("ansible.builtin.iptables", "iptables"))
        if args is not None and rule is None and not disabled(task, conditions):
            interface = args.get("in_interface")
            every_bridge = interface is None or (isinstance(interface, str) and interface.startswith("!") and len(interface) > 1)
            if (args.get("chain") == "DOCKER-USER" and str(args.get("destination")) in METADATA and args.get("jump") == "DROP"
                    and args.get("state", "present") == "present" and every_bridge):
                rule = index
        args = module_args(task, ("community.general.iptables_state", "iptables_state"))
        if args is not None and save is None and args.get("state") == "saved" and not disabled(task, conditions):
            save = index
        if task.get("name") == VERIFY_TASK and verify is None and not disabled(task, conditions):
            verify = index
    if rule is None:
        return "no enabled ansible.builtin.iptables task on chain DOCKER-USER drops 169.254.169.254 from every bridge but at most one negated exemption (a rule on one interface, such as docker0, is refused)"
    if save is None:
        return "no enabled community.general.iptables_state task saves the rule, so it is gone after a reboot"
    if verify is None:
        return f"no enabled task named {VERIFY_TASK!r} verifies the rule on the host"
    if not rule < verify or not save < verify:
        return "the host-side verification runs before the rule is in place and saved"
    return None


def hops(text, name):
    found = re.findall(rf"(?m)^  {name} += ([0-9]+)$", text)
    return int(found[0]) if len(found) == 1 else None


def metadata_item():
    problem = None
    try:
        text = (ROOT / MODULE / "hosts.tf").read_text()
        tasks = production_play()
    except (OSError, yaml.YAMLError) as e:
        text, tasks, problem = "", [], f"the module's hosts.tf or the exchange play is unreadable: {e}"
    exchange, verifier = hops(text, "exchange_metadata_hops"), hops(text, "verifier_metadata_hops")
    if problem:
        pass
    elif exchange not in (1, 2):
        problem = f"hosts.tf names the exchange host's metadata hop limit {exchange!r}, not exactly one local exchange_metadata_hops of 1 or 2"
    elif verifier != 1:
        problem = f"hosts.tf names the verifier host's metadata hop limit {verifier!r}, not 1; plan 1zzd's deployment raises it only under the #496 guard"
    elif exchange == 2:
        guard = guard_problem(tasks)
        if guard:
            problem = f"the exchange host keeps metadata hop limit 2, but the play has no #496 guard in force: {guard}"
    item("P11", "the_instance_role_is_reachable_only_where_a_container_needs_it", problem)


def aws_json(*args):
    r = subprocess.run(["aws", *args, "--output", "json"], capture_output=True, text=True, timeout=120)
    if r.returncode != 0:
        return None, (r.stderr.strip() or f"aws {' '.join(args)} exited {r.returncode}")
    try:
        return json.loads(r.stdout), None
    except json.JSONDecodeError:
        return None, f"aws {' '.join(args)} did not answer JSON"


def listed(value):
    return value if isinstance(value, list) else [value]


def outside(document, account):
    found = []
    for statement in listed((document or {}).get("Statement", [])):
        if not isinstance(statement, dict) or statement.get("Effect") != "Allow":
            continue
        if "NotPrincipal" in statement:
            found.append("a NotPrincipal")
        principal = statement.get("Principal")
        if principal == "*":
            found.append("everyone")
            continue
        if not isinstance(principal, dict):
            continue
        for kind, values in principal.items():
            for value in listed(values):
                if kind == "Service":
                    continue
                if kind == "AWS" and (value == account or str(value).startswith(f"arn:aws:iam::{account}:")):
                    continue
                if kind == "Federated" and re.match(rf"^arn:aws:iam::{account}:(saml-provider|oidc-provider)/", str(value)):
                    continue
                found.append(f"{kind} {value}")
    return found


def identity_item(config, account):
    name = "nothing_outside_production_can_act_inside_it"
    if account is None:
        item("P12", name, "there is no production account to judge the session and roles against")
        return
    problems = []
    caller, error = aws_json("sts", "get-caller-identity")
    arn = str((caller or {}).get("Arn", ""))
    if error:
        problems.append(f"the caller cannot be read: {error}")
    elif not arn.startswith((f"arn:aws:sts::{account}:", f"arn:aws:iam::{account}:")):
        problems.append("the caller's ARN is not in the production account")
    else:
        m = re.match(rf"^arn:aws:sts::{account}:assumed-role/([^/]+)/", arn)
        if m and m.group(1) == "OrganizationAccountAccessRole":
            problems.append("the caller is an OrganizationAccountAccessRole session, which the management account can take")
        elif m:
            role, error = aws_json("iam", "get-role", "--role-name", m.group(1))
            if error:
                problems.append(f"the caller's role {m.group(1)} cannot be read: {error}")
            else:
                reach = outside((role.get("Role") or {}).get("AssumeRolePolicyDocument"), account)
                if reach:
                    problems.append(f"the caller's role {m.group(1)} trusts outside production: {reach}")
    roles, error = aws_json("iam", "list-roles")
    if error:
        problems.append(f"the account's roles cannot be listed: {error}")
    else:
        for role in (roles or {}).get("Roles", []):
            reach = outside(role.get("AssumeRolePolicyDocument"), account)
            if reach:
                problems.append(f"role {role.get('RoleName')} trusts outside production: {reach}")
    organization, error = aws_json("organizations", "describe-organization")
    if error and "AWSOrganizationsNotInUseException" in error:
        pass
    elif error:
        problems.append(f"organization membership cannot be read: {error}")
    else:
        management = str((organization.get("Organization") or {}).get("MasterAccountId", ""))
        signoff = read(config / SIGNOFF)
        try:
            record = json.loads(signoff) if signoff else None
        except json.JSONDecodeError:
            record = None
        if not isinstance(record, dict):
            problems.append(f"the account is in an organization whose management account can reach it, and there is no owner sign-off {SIGNOFF}")
        elif record.get("management_account") != management:
            problems.append("the owner's sign-off names another management account than this organization's")
        elif not isinstance(record.get("restricted_by"), str) or not record["restricted_by"].strip():
            problems.append("the owner's sign-off does not say what restricts the management account")
        elif not re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", str(record.get("accepted", ""))):
            problems.append("the owner's sign-off has no acceptance date")
    item("P12", name, "; ".join(problems) or None)


def main():
    if len(sys.argv) != 3:
        sys.exit("usage: production-preflight.py <config directory> <caller account>")
    config, caller = Path(sys.argv[1]), sys.argv[2]
    account = account_items(config, caller)
    tfvars_items(config)
    ssh_item(config)
    cidr_item(config)
    recipients_item(config)
    phase_item()
    clean_item()
    metadata_item()
    identity_item(config, account)
    failed = 0
    for number, name, problem in results:
        if problem:
            failed += 1
            print(f"FAIL {number} {name}: {problem}")
        else:
            print(f"PASS {number} {name}")
    if failed:
        print(f"production preflight: {failed} item(s) failed; nothing was planned or applied")
        sys.exit(1)
    print("production preflight: every item passed")


if __name__ == "__main__":
    main()
