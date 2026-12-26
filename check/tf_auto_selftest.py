import copy
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

try:
    import yaml
except ImportError:
    sys.exit("FAIL: PyYAML is required (pip install PyYAML==6.0.3)")

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
TF_AUTO = ROOT / "deploy" / "aws" / "tf-auto.sh"
CLASSIFIER = ROOT / "deploy" / "aws" / "pilot-plan-class.py"
WORKFLOW = ROOT / ".github" / "workflows" / "infra-pilot.yml"
CI_JOBS = HERE / "ci_jobs.py"
PILOT = "688090942172"
SHA = re.compile(r"[0-9a-f]{40}")

SECRETS = [
    PILOT,
    "361248982964",
    "arn:aws:iam::688090942172:role/fbx-pilot-writer",
    "203.0.113.77",
    "198.51.100.0/24",
    "alerts@example.invalid",
    "tester.one@example.invalid",
    "ami-0aa74bed6520568b7",
    "sekret-variable-value",
]
LEAK = re.compile(r"\b\d{12}\b|arn:aws|\b\d{1,3}(?:\.\d{1,3}){3}\b|[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}|ami-[0-9a-f]+|sekret")

FAKE_TERRAFORM = r'''#!{python} -I
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
with open(os.environ["FAKE_LOG"], "a") as log:
    log.write("terraform " + " ".join(args) + "\n")
if not args or not args[0].startswith("-chdir="):
    print("Error: the stand-in expects -chdir= first, as the wrappers call it", file=sys.stderr)
    sys.exit(1)
cmd, rest = (args[1], args[2:]) if len(args) > 1 else ("", [])
def flags(allowed):
    names, files = [], []
    for a in rest:
        if a.startswith("-"):
            name = a.split("=", 1)[0]
            if name not in allowed:
                print(f"Error: Failed to parse command-line flags\n\nflag provided but not defined: {name}", file=sys.stderr)
                sys.exit(1)
            names.append(a)
        else:
            files.append(a)
    return names, files
if cmd == "init":
    flags({"-input", "-reconfigure", "-backend-config"})
    if os.environ.get("FAKE_INIT_FAIL"):
        print("Error: Failed to install provider", file=sys.stderr)
        sys.exit(1)
    sys.exit(0)
if cmd == "plan":
    names, files = flags({"-input", "-var-file", "-detailed-exitcode", "-out", "-var"})
    if files:
        print("Error: Too many command line arguments", file=sys.stderr)
        sys.exit(1)
    out = [n.split("=", 1)[1] for n in names if n.startswith("-out=")]
    queue = Path(os.environ["FAKE_PLANS"])
    plans = json.loads(queue.read_text())
    if not plans:
        print("fake terraform: no plan left in the queue", file=sys.stderr)
        sys.exit(1)
    plan = plans.pop(0)
    queue.write_text(json.dumps(plans))
    print("Terraform will perform the following actions: account 688090942172 role arn:aws:iam::688090942172:role/fbx-pilot-writer from 203.0.113.77 mail alerts@example.invalid var sekret-variable-value")
    if plan.get("_error"):
        print("Error: reading 688090942172 alerts@example.invalid failed", file=sys.stderr)
        sys.exit(1)
    if out:
        Path(out[0]).write_text(json.dumps(plan))
    if "-detailed-exitcode" in names:
        sys.exit(plan["_exit"])
    sys.exit(0)
if cmd == "show":
    names, files = flags({"-json", "-no-color"})
    if len(files) != 1 or not Path(files[0]).is_file():
        print("Error: Failed to read the given file as a state or plan file", file=sys.stderr)
        sys.exit(1)
    plan = json.loads(Path(files[0]).read_text())
    if "-json" not in names:
        print("Terraform will perform the following actions: 688090942172 alerts@example.invalid")
        sys.exit(0)
    plan.pop("_exit", None)
    print(json.dumps(plan))
    sys.exit(0)
if cmd == "apply":
    names, files = flags({"-input", "-auto-approve"})
    if len(files) != 1 or not Path(files[0]).is_file():
        print("Error: Failed to load the given plan file", file=sys.stderr)
        sys.exit(1)
    if os.environ.get("FAKE_STALE"):
        print("Error: Saved plan is stale\n\nThe given plan file can no longer be applied because the state was changed by another operation", file=sys.stderr)
        sys.exit(1)
    print("Apply complete! Resources: 0 added, 1 changed, 0 destroyed. 688090942172")
    sys.exit(0)
print(f"fake terraform: unexpected command {cmd}", file=sys.stderr)
sys.exit(1)
'''

FAKE_AWS = r'''#!/usr/bin/env bash
printf 'aws %s\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo 688090942172 ;;
  *) echo "fake aws: unexpected $*" >&2; exit 2 ;;
esac
'''

FAKE_GH = r'''#!{python} -I
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
state_path = Path(os.environ["FAKE_GH_STATE"])
with open(os.environ["FAKE_LOG"], "a") as log:
    log.write("gh " + " ".join(args) + "\n")
if not os.environ.get("GH_TOKEN"):
    print("To get started with GitHub CLI, please run:  gh auth login", file=sys.stderr)
    sys.exit(4)
if not os.environ.get("GH_REPO"):
    print("failed to determine base repo", file=sys.stderr)
    sys.exit(1)
state = json.loads(state_path.read_text())
def parse(rest, takes_value, switches=()):
    opts, pos, i = {}, [], 0
    while i < len(rest):
        a = rest[i]
        if a.startswith("--"):
            name, eq, val = a[2:].partition("=")
            if name in switches:
                opts[name] = True
            elif name in takes_value:
                if not eq:
                    i += 1
                    if i >= len(rest):
                        print(f"flag needs an argument: --{name}", file=sys.stderr)
                        sys.exit(1)
                    val = rest[i]
                opts.setdefault(name, []).append(val)
            else:
                print(f"unknown flag: --{name}", file=sys.stderr)
                sys.exit(1)
        else:
            pos.append(a)
        i += 1
    return opts, pos
def find(number):
    for issue in state["issues"]:
        if str(issue["number"]) == number:
            return issue
    print(f"GraphQL: Could not resolve to an issue with the number of {number}.", file=sys.stderr)
    sys.exit(1)
def save():
    state_path.write_text(json.dumps(state))
group, verb, rest = (args + ["", ""])[0], (args + ["", ""])[1], args[2:]
if (group, verb) == ("issue", "list"):
    opts, pos = parse(rest, {"label", "state", "json", "jq", "limit"})
    if pos or opts.get("json") != ["number"] or opts.get("jq") != [".[].number"]:
        print("fake gh: issue list is called only as --json number --jq .[].number", file=sys.stderr)
        sys.exit(1)
    labels = opts.get("label", [])
    want = (opts.get("state") or ["open"])[0]
    for issue in state["issues"]:
        if all(l in issue["labels"] for l in labels) and (want == "all" or issue["state"] == want):
            print(issue["number"])
    sys.exit(0)
if (group, verb) == ("issue", "create"):
    opts, pos = parse(rest, {"title", "label", "body-file", "body"})
    if pos or not opts.get("title") or not (opts.get("body-file") or opts.get("body")):
        print("fake gh: issue create needs --title and a body", file=sys.stderr)
        sys.exit(1)
    for label in opts.get("label", []):
        if label not in state["labels"]:
            print(f"could not add label: '{label}' not found", file=sys.stderr)
            sys.exit(1)
    body = Path(opts["body-file"][0]).read_text() if opts.get("body-file") else opts["body"][0]
    number = len(state["issues"]) + 1
    state["issues"].append({"number": number, "title": opts["title"][0], "labels": opts.get("label", []), "state": "open", "body": body, "comments": []})
    save()
    print(f"https://github.com/{os.environ['GH_REPO']}/issues/{number}")
    sys.exit(0)
if (group, verb) == ("issue", "edit"):
    opts, pos = parse(rest, {"body-file", "body"})
    if len(pos) != 1:
        print("fake gh: issue edit takes one issue number", file=sys.stderr)
        sys.exit(1)
    issue = find(pos[0])
    issue["body"] = Path(opts["body-file"][0]).read_text() if opts.get("body-file") else opts["body"][0]
    save()
    sys.exit(0)
if (group, verb) == ("issue", "comment"):
    opts, pos = parse(rest, {"body-file", "body"})
    if len(pos) != 1 or not (opts.get("body-file") or opts.get("body")):
        print("fake gh: issue comment takes one issue number and a body", file=sys.stderr)
        sys.exit(1)
    issue = find(pos[0])
    issue["comments"].append(Path(opts["body-file"][0]).read_text() if opts.get("body-file") else opts["body"][0])
    save()
    sys.exit(0)
if (group, verb) == ("issue", "close"):
    opts, pos = parse(rest, {"comment", "reason"})
    if len(pos) != 1:
        print("fake gh: issue close takes one issue number", file=sys.stderr)
        sys.exit(1)
    issue = find(pos[0])
    issue["state"] = "closed"
    issue["comments"] += opts.get("comment", [])
    save()
    sys.exit(0)
if (group, verb) == ("label", "create"):
    opts, pos = parse(rest, {"color", "description"}, {"force"})
    if len(pos) != 1:
        print("fake gh: label create takes one name", file=sys.stderr)
        sys.exit(1)
    if pos[0] in state["labels"] and not opts.get("force"):
        print(f"label with name \"{pos[0]}\" already exists; use `--force` to update its color and description", file=sys.stderr)
        sys.exit(1)
    if pos[0] not in state["labels"]:
        state["labels"].append(pos[0])
    save()
    sys.exit(0)
print(f"fake gh: unexpected {' '.join(args)}", file=sys.stderr)
sys.exit(1)
'''


def plan(*changes, outputs=None, complete=True, errored=False):
    p = {"format_version": "1.2", "terraform_version": "1.9.8", "complete": complete, "errored": errored,
         "variables": {"alert_email": {"value": "alerts@example.invalid"}, "operator_cidr": {"value": "198.51.100.0/24"},
                       "exchange_ami": {"value": "ami-0aa74bed6520568b7"}, "budget_usd": {"value": "sekret-variable-value"}},
         "resource_changes": list(changes), "output_changes": outputs or {}}
    real = [c for c in changes if c["change"]["actions"] not in (["no-op"], ["read"])]
    real_outputs = [o for o in (outputs or {}).values() if o["actions"] != ["no-op"]]
    p["_exit"] = 2 if real or real_outputs else 0
    return p


def rc(rtype, name, actions, before=None, after=None, index=None, mode="managed", unknown=None, extra=None):
    address = f"{rtype}.{name}" + (f"[{json.dumps(index)}]" if index is not None else "")
    if mode == "data":
        address = "data." + address
    change = {"actions": actions, "before": before, "after": after, "after_unknown": unknown or {}}
    change.update(extra or {})
    entry = {"address": address, "mode": mode, "type": rtype, "name": name, "provider_name": "registry.terraform.io/hashicorp/aws", "change": change}
    if index is not None:
        entry["index"] = index
    return entry


ALARM_BEFORE = {"alarm_name": "fbx-pilot-database-backup-disk-exhaustion", "alarm_description": "At the current WAL growth the host's free disk lasts under 12 hours", "threshold": 12,
                "alarm_actions": [f"arn:aws:sns:us-east-1:{PILOT}:fbx-pilot-alerts"]}
ALARM_AFTER = dict(ALARM_BEFORE, alarm_description="At the recent WAL growth the host's free disk lasts under 12 hours")
SAFE_ALARM = rc("aws_cloudwatch_metric_alarm", "database_backup_disk_exhaustion", ["update"], ALARM_BEFORE, ALARM_AFTER)
EMPTY = plan(rc("aws_s3_bucket", "primary", ["no-op"], {"bucket": f"fbx-pilot-records-primary-{PILOT}-us-east-1-an"}, {"bucket": f"fbx-pilot-records-primary-{PILOT}-us-east-1-an"}),
             rc("aws_caller_identity", "current", ["read"], None, {"account_id": PILOT}, mode="data"))
SAFE = plan(SAFE_ALARM)
EXCHANGE_DISK = plan(rc("aws_instance", "exchange", ["update"], {"root_block_device": [{"volume_size": 20}], "public_ip": "203.0.113.77"}, {"root_block_device": [{"volume_size": 40}], "public_ip": "203.0.113.77"}))
REPLACE = plan(rc("aws_eip", "exchange", ["delete", "create"], {"public_ip": "203.0.113.77"}, {"public_ip": None}, unknown={"public_ip": True},
                  extra={"replace_paths": [["domain"]]}))
IAM = plan(rc("aws_iam_role_policy", "writer", ["update"], {"policy": json.dumps({"Resource": "arn:aws:iam::688090942172:role/fbx-pilot-writer"})},
              {"policy": json.dumps({"Resource": "arn:aws:iam::688090942172:role/fbx-pilot-writer", "Sid": "LockInTheRetentionBand"})}))
UNKNOWN = plan(rc("aws_shiny_new_thing", "pilot", ["update"], {"setting": "a"}, {"setting": "b"}))
ALARM_CREATE = plan(rc("aws_cloudwatch_metric_alarm", "new_alarm", ["create"], None, dict(ALARM_AFTER, alarm_name="fbx-pilot-new")))
ALARM_THRESHOLD = plan(rc("aws_cloudwatch_metric_alarm", "database_backup_disk_exhaustion", ["update"], ALARM_BEFORE, dict(ALARM_BEFORE, threshold=6)))
OUTPUTS_ONLY = plan(outputs={"registry": {"actions": ["update"], "before": f"{PILOT}.dkr.ecr.us-east-1.amazonaws.com", "after": f"{PILOT}.dkr.ecr.us-west-2.amazonaws.com"}})
REDACT = plan(
    copy.deepcopy(SAFE_ALARM),
    rc("aws_ecr_repository", "services", ["create"], None, {"name": "fbx-postgres", "registry_id": PILOT}, index=f"{PILOT}.dkr.ecr.us-east-1.amazonaws.com/alerts@example.invalid"),
    rc("aws_route53_record", "host", ["update"], {"records": ["203.0.113.77"], "alerts@example.invalid": "x"}, {"records": ["198.51.100.9"], "alerts@example.invalid": "y"}),
    outputs={"exchange_public_ip": {"actions": ["update"], "before": "203.0.113.77", "after": "198.51.100.9"}},
)

STOP_CASES = {
    "a delete": (plan(rc("aws_sns_topic", "alerts", ["delete"], {"arn": "x"}, None)), "delete"),
    "a replace, create before delete": (plan(rc("aws_key_pair", "exchange", ["create", "delete"], {"key_name": "a"}, {"key_name": "b"})), "replace"),
    "a replace, delete before create": (REPLACE, "replace"),
    "an IAM role policy": (IAM, "IAM"),
    "an IAM role's trust": (plan(rc("aws_iam_role", "exchange", ["update"], {"assume_role_policy": "a"}, {"assume_role_policy": "b"})), "IAM"),
    "a security group ingress rule": (plan(rc("aws_vpc_security_group_ingress_rule", "ssh", ["update"], {"cidr_ipv4": "198.51.100.0/24"}, {"cidr_ipv4": "0.0.0.0/0"})), "security group"),
    "a security group": (plan(rc("aws_security_group", "exchange", ["update"], {"description": "a"}, {"description": "b"})), "security group"),
    "a KMS key": (plan(rc("aws_kms_key", "records", ["update"], {"deletion_window_in_days": 30}, {"deletion_window_in_days": 7})), "KMS"),
    "a bucket policy": (plan(rc("aws_s3_bucket_policy", "primary", ["update"], {"policy": "a"}, {"policy": "b"})), "bucket policy"),
    "an Object Lock setting": (plan(rc("aws_s3_bucket_object_lock_configuration", "test", ["update"], {"rule": [{"days": 1}]}, {"rule": [{"days": 2}]})), "Object Lock"),
    "a versioning setting": (plan(rc("aws_s3_bucket_versioning", "primary", ["update"], {"status": "Enabled"}, {"status": "Suspended"})), "versioning"),
    "the exchange instance": (EXCHANGE_DISK, "exchange"),
    "a DNS record": (plan(rc("aws_route53_record", "host", ["update"], {"ttl": 300}, {"ttl": 60})), "DNS"),
    "an unknown resource type": (UNKNOWN, "aws_shiny_new_thing.pilot"),
    "a create, not an in-place update": (ALARM_CREATE, "create"),
    "an alarm attribute off the allowlist": (ALARM_THRESHOLD, "threshold"),
    "an import": (plan(rc("aws_cloudwatch_metric_alarm", "imported", ["no-op"], ALARM_BEFORE, ALARM_BEFORE, extra={"importing": {"id": "x"}})), "import"),
    "a moved address": (plan(dict(rc("aws_cloudwatch_metric_alarm", "renamed", ["no-op"], ALARM_BEFORE, ALARM_BEFORE), previous_address="aws_cloudwatch_metric_alarm.old")), "moved"),
    "a forget": (plan(rc("aws_cloudwatch_metric_alarm", "gone", ["forget"], ALARM_BEFORE, None)), "forget"),
    "an incomplete plan": (plan(copy.deepcopy(SAFE_ALARM), complete=False), "complete"),
    "an errored plan": (plan(copy.deepcopy(SAFE_ALARM), errored=True), "errored"),
    "a resource in a module": (plan(dict(copy.deepcopy(SAFE_ALARM), module_address="module.extra", address="module.extra.aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion")), "module"),
    "a safe update beside an IAM change": (plan(copy.deepcopy(SAFE_ALARM), IAM["resource_changes"][0]), "IAM"),
}


class Sandbox:
    def __init__(self, tmp, name, path_without=()):
        self.dir = Path(tmp) / name
        self.bin = self.dir / "bin"
        self.config = self.dir / "config"
        self.bin.mkdir(parents=True)
        self.config.mkdir()
        (self.config / "pilot.tfvars").write_text('alert_email = "alerts@example.invalid"\n')
        (self.config / "try-host-operator-cidr").write_text("198.51.100.0/24\n")
        (self.config / "try-host-ssh.pub").write_text("ssh-ed25519 AAAA\n")
        self.log = self.dir / "log"
        self.log.write_text("")
        self.plans = self.dir / "plans.json"
        self.plans.write_text("[]")
        self.gh_state = self.dir / "gh.json"
        self.gh_state.write_text(json.dumps({"issues": [], "labels": []}))
        tools = {"terraform": FAKE_TERRAFORM.replace("{python}", sys.executable), "aws": FAKE_AWS, "gh": FAKE_GH.replace("{python}", sys.executable)}
        for tool, text in tools.items():
            if tool in path_without:
                continue
            (self.bin / tool).write_text(text)
            (self.bin / tool).chmod(0o755)
        system = []
        for tool in ("bash", "python3", "sha256sum", "cat", "mkdir", "rm", "mv", "cp", "chmod", "tail", "head", "cut", "printf", "date", "dirname", "basename", "env", "grep", "sed", "tr", "wc", "mktemp", "tee", "awk", "sort", "uniq", "stat", "test", "readlink"):
            found = shutil.which(tool)
            if found and tool not in path_without:
                link = self.dir / "sys" / tool
                link.parent.mkdir(exist_ok=True)
                if not link.exists():
                    link.symlink_to(found)
                system.append(tool)
        self.path = f"{self.bin}:{self.dir / 'sys'}"

    def queue(self, *plans):
        self.plans.write_text(json.dumps(list(plans)))

    def gh(self):
        return json.loads(self.gh_state.read_text())

    def run(self, *args, env=None):
        e = {"PATH": self.path, "HOME": str(self.dir), "FAKE_LOG": str(self.log), "FAKE_PLANS": str(self.plans), "FAKE_GH_STATE": str(self.gh_state),
             "FBX_PILOT_CONFIG": str(self.config), "GH_TOKEN": "ghs_selftest", "GH_REPO": "owner/fbx-exchange", "LANG": "C.UTF-8"}
        e.update(env or {})
        return subprocess.run(["bash", str(TF_AUTO), *args], capture_output=True, text=True, env=e, timeout=120)

    def applies(self):
        return [line for line in self.log.read_text().splitlines() if re.match(r"^terraform -chdir=\S+ apply ", line)]

    def plans_run(self):
        return [line for line in self.log.read_text().splitlines() if re.match(r"^terraform -chdir=\S+ plan ", line)]


def classify(tmp, p, name):
    path = Path(tmp) / f"{name}.json"
    path.write_text(json.dumps({k: v for k, v in p.items() if k != "_exit"}))
    return subprocess.run([sys.executable, "-I", str(CLASSIFIER), str(path)], capture_output=True, text=True, timeout=60)


def last(text):
    lines = [line for line in text.splitlines() if line.strip()]
    return lines[-1] if lines else ""


def leaks(text):
    return sorted({m.group(0) for m in LEAK.finditer(text)} | {s for s in SECRETS if s in text})


def main():
    for tool in ("bash", "sha256sum"):
        if not shutil.which(tool):
            sys.exit(f"FAIL: {tool} is required")
    for path in (TF_AUTO, CLASSIFIER, WORKFLOW):
        if not path.is_file():
            sys.exit(f"FAIL: {path.relative_to(ROOT)} is missing")
    fails = []
    passes = []

    def check(ok, name, detail):
        (passes if ok else fails).append(name if ok else f"{name}: {detail}")

    with tempfile.TemporaryDirectory() as tmp:
        r = classify(tmp, EMPTY, "empty")
        check(r.returncode == 0 and last(r.stdout) == "none", "an_empty_plan_is_none", f"exit {r.returncode}, last line {last(r.stdout)!r}")
        r = classify(tmp, SAFE, "safe")
        check(r.returncode == 0 and last(r.stdout) == "safe", "an_alarm_description_update_is_safe", f"exit {r.returncode}, last line {last(r.stdout)!r}")
        r = classify(tmp, OUTPUTS_ONLY, "outputs")
        check(r.returncode == 0 and last(r.stdout) == "safe", "an_output_only_change_is_safe", f"exit {r.returncode}, last line {last(r.stdout)!r}")
        for what, (p, reason) in STOP_CASES.items():
            r = classify(tmp, p, "stop")
            line = last(r.stdout)
            check(r.returncode == 3 and line.startswith("stop ") and reason in line, f"stop_on {what}", f"exit {r.returncode}, last line {line!r}, wanted a stop naming {reason!r}")
        for bad, why in (("[]", "not an object"), ("{", "not JSON"), ('{"format_version": "1.2", "resource_changes": {}}', "resource_changes not a list")):
            path = Path(tmp) / "bad.json"
            path.write_text(bad)
            r = subprocess.run([sys.executable, "-I", str(CLASSIFIER), str(path)], capture_output=True, text=True, timeout=60)
            check(r.returncode not in (0, 3), f"an_unreadable_plan_is_an_error ({why})", f"exit {r.returncode}")

        s = Sandbox(tmp, "empty")
        s.queue(EMPTY)
        summary = s.dir / "summary.txt"
        r = s.run("plan", str(summary))
        check(r.returncode == 0 and last(r.stdout) == "none" and summary.is_file() and last(summary.read_text()) == "none", "tf_auto_plan_of_an_empty_plan_says_none", f"exit {r.returncode}: {r.stdout}{r.stderr}")
        r = s.run("apply", str(summary))
        check(r.returncode == 0 and not s.applies(), "tf_auto_apply_of_an_empty_plan_applies_nothing", f"exit {r.returncode}, applies {s.applies()}: {r.stdout}{r.stderr}")
        private = s.config / "pilot-auto"
        planjson = private / "plan.json"
        check(planjson.is_file() and stat.S_IMODE(planjson.stat().st_mode) == 0o600 and stat.S_IMODE(private.stat().st_mode) == 0o700 and ROOT not in planjson.resolve().parents,
              "the_plan_json_is_owner_only_outside_the_checkout", f"{planjson} exists={planjson.is_file()}")
        check(any("-detailed-exitcode" in line for line in s.plans_run()), "tf_auto_plans_with_the_detailed_exit_code", s.log.read_text())

        s = Sandbox(tmp, "safe")
        s.queue(SAFE, EMPTY)
        r = s.run("plan", str(summary))
        check(r.returncode == 0 and last(r.stdout) == "safe", "tf_auto_plan_of_a_safe_plan_says_safe", f"exit {r.returncode}: {r.stdout}{r.stderr}")
        r = s.run("apply", str(summary))
        want = f"apply -input=false {s.config / 'pilot.plan'}"
        applied = s.applies()
        check(r.returncode == 0 and len(applied) == 1 and applied[0].endswith(want) and len(s.plans_run()) == 2,
              "a_safe_plan_is_applied_from_its_saved_file_then_plans_clean", f"exit {r.returncode}, applies {applied}, plans {s.plans_run()}: {r.stdout}{r.stderr}")
        r = s.run("apply", str(summary))
        check(r.returncode != 0 and len(s.applies()) == 1, "a_classified_plan_is_applied_once", f"second apply exit {r.returncode}, applies {s.applies()}")

        s = Sandbox(tmp, "dirty-after")
        s.queue(SAFE, SAFE)
        s.run("plan", str(summary))
        r = s.run("apply", str(summary))
        check(r.returncode != 0 and len(s.applies()) == 1, "an_apply_that_leaves_a_non_empty_plan_fails", f"exit {r.returncode}, applies {s.applies()}: {r.stdout}{r.stderr}")

        for what, p in (("replace", REPLACE), ("iam", IAM), ("unknown", UNKNOWN)):
            s = Sandbox(tmp, f"stop-{what}")
            s.queue(p)
            r = s.run("plan", str(summary))
            check(r.returncode == 3 and last(r.stdout).startswith("stop "), f"tf_auto_plan_with_{what}_says_stop_exit_3", f"exit {r.returncode}: {r.stdout}{r.stderr}")
            r = s.run("apply", str(summary))
            check(r.returncode != 0 and not s.applies(), f"tf_auto_apply_refuses_a_stop_plan_with_{what}", f"exit {r.returncode}, applies {s.applies()}")

        s = Sandbox(tmp, "never-planned")
        r = s.run("apply", str(summary))
        check(r.returncode != 0 and not s.applies() and "plan" in (r.stdout + r.stderr), "apply_is_refused_without_a_saved_plan", f"exit {r.returncode}, applies {s.applies()}: {r.stdout}{r.stderr}")

        s = Sandbox(tmp, "changed")
        s.queue(SAFE, EMPTY)
        s.run("plan", str(summary))
        (s.config / "pilot.plan").write_text(json.dumps(IAM))
        r = s.run("apply", str(summary))
        check(r.returncode != 0 and not s.applies(), "apply_is_refused_when_the_saved_plan_changed_after_it_was_judged", f"exit {r.returncode}, applies {s.applies()}: {r.stdout}{r.stderr}")

        s = Sandbox(tmp, "stale")
        s.queue(SAFE, EMPTY)
        s.run("plan", str(summary))
        r = s.run("apply", str(summary), env={"FAKE_STALE": "1"})
        check(r.returncode != 0 and len(s.plans_run()) == 1, "a_stale_saved_plan_fails_and_is_not_planned_over", f"exit {r.returncode}, plans {s.plans_run()}")

        s = Sandbox(tmp, "phase-refused")
        s.queue(REPLACE)
        s.run("plan", str(summary))
        r = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r.returncode == 0 and len(halts) == 1 and "refused before apply" in halts[0]["body"] and "did not apply" not in halts[0]["body"],
              "a_refusal_before_apply_says_refused_before_apply_in_the_halt_issue", f"exit {r.returncode}: {halts} {r.stderr}")

        s = Sandbox(tmp, "phase-verify-failed")
        s.queue(SAFE, {"_error": True, "_exit": 1})
        s.run("plan", str(summary))
        r = s.run("apply", str(summary))
        r2 = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r.returncode != 0 and len(s.applies()) == 1 and r2.returncode == 0 and len(halts) == 1
              and "apply ran and the verifying plan failed" in halts[0]["body"] and "did not apply" not in halts[0]["body"],
              "an_apply_whose_verifying_plan_failed_says_the_apply_ran_and_the_plan_failed", f"apply exit {r.returncode}, halt exit {r2.returncode}: {halts} {r.stdout}{r.stderr}{r2.stderr}")

        s = Sandbox(tmp, "phase-verify-changes")
        s.queue(SAFE, SAFE)
        s.run("plan", str(summary))
        r = s.run("apply", str(summary))
        r2 = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r.returncode != 0 and len(s.applies()) == 1 and r2.returncode == 0 and len(halts) == 1
              and "apply ran and the verifying plan still shows changes" in halts[0]["body"] and "did not apply" not in halts[0]["body"],
              "an_apply_whose_verifying_plan_still_shows_changes_says_so_in_the_halt_issue", f"apply exit {r.returncode}, halt exit {r2.returncode}: {halts} {r.stdout}{r.stderr}{r2.stderr}")
        driftsummary = s.dir / "drift-summary.txt"
        s.queue(SAFE)
        r = s.run("drift", str(driftsummary))
        drifts = [i for i in s.gh()["issues"] if "infra-drift" in i["labels"]]
        check(r.returncode == 0 and len(drifts) == 1 and "apply ran and the verifying plan still shows changes" in drifts[0]["body"],
              "the_drift_issue_states_the_phase_reached_by_the_last_apply", f"exit {r.returncode}: {drifts} {r.stderr}")

        s = Sandbox(tmp, "phase-uncertain")
        s.queue(SAFE, EMPTY)
        s.run("plan", str(summary))
        r = s.run("apply", str(summary), env={"FAKE_STALE": "1"})
        r2 = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r.returncode != 0 and len(s.applies()) == 1 and r2.returncode == 0 and len(halts) == 1
              and "apply outcome uncertain" in halts[0]["body"] and "did not apply" not in halts[0]["body"],
              "an_apply_that_did_not_finish_cleanly_says_its_outcome_is_uncertain", f"apply exit {r.returncode}, halt exit {r2.returncode}: {halts} {r.stdout}{r.stderr}{r2.stderr}")

        s = Sandbox(tmp, "phase-missing")
        s.queue(IAM)
        r = s.run("drift", str(s.dir / "drift-missing.txt"))
        drifts = [i for i in s.gh()["issues"] if "infra-drift" in i["labels"]]
        r2 = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r.returncode == 0 and len(drifts) == 1 and "phase: unknown" in drifts[0]["body"]
              and "refused before apply" not in drifts[0]["body"] and "no apply ran" not in drifts[0]["body"]
              and r2.returncode == 0 and len(halts) == 1 and "phase: unknown" in halts[0]["body"]
              and "refused before apply" not in halts[0]["body"],
              "a_missing_phase_file_is_reported_as_unknown_not_refused_before_apply",
              f"drift exit {r.returncode}, halt exit {r2.returncode}: {drifts} {halts} {r.stdout}{r.stderr}{r2.stderr}")

        s = Sandbox(tmp, "phase-later-plan")
        s.queue(SAFE, SAFE)
        s.run("plan", str(summary))
        r = s.run("apply", str(summary))
        s.queue(REPLACE)
        rp = s.run("plan", str(summary))
        r2 = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r.returncode != 0 and rp.returncode == 3 and r2.returncode == 0 and len(halts) == 1
              and "apply ran and the verifying plan still shows changes" in halts[0]["body"]
              and "refused before apply" not in halts[0]["body"],
              "a_later_plan_does_not_erase_the_apply_phase_from_the_halt_issue",
              f"apply exit {r.returncode}, plan exit {rp.returncode}, halt exit {r2.returncode}: {halts} {r.stdout}{r.stderr}{r2.stderr}")

        s = Sandbox(tmp, "phase-later-refusal")
        s.queue(SAFE, SAFE)
        s.run("plan", str(summary))
        r = s.run("apply", str(summary))
        s.queue(SAFE)
        s.run("plan", str(summary))
        (s.config / "pilot.plan").write_text(json.dumps(IAM))
        rr = s.run("apply", str(summary))
        r2 = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r.returncode != 0 and rr.returncode != 0 and len(s.applies()) == 1 and r2.returncode == 0 and len(halts) == 1
              and "apply ran and the verifying plan still shows changes" in halts[0]["body"]
              and "refused before apply" not in halts[0]["body"],
              "a_refused_apply_does_not_erase_the_apply_phase_from_the_halt_issue",
              f"apply exits {r.returncode} {rr.returncode}, halt exit {r2.returncode}: {halts} {rr.stdout}{rr.stderr}{r2.stderr}")

        def wrong_aws(s):
            (s.bin / "aws").write_text("#!/usr/bin/env bash\necho 111122223333\n")
            (s.bin / "aws").chmod(0o755)
        for name, break_plan in (("missing-terraform", lambda s: (s.bin / "terraform").unlink()),
                                 ("wrong-credentials", wrong_aws),
                                 ("missing-tfvars", lambda s: (s.config / "pilot.tfvars").unlink())):
            s = Sandbox(tmp, f"preflight-{name}")
            s.queue(SAFE, EMPTY)
            s.run("plan", str(summary))
            break_plan(s)
            r = s.run("apply", str(summary))
            r2 = s.run("halt", str(summary))
            halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
            check(r.returncode != 0 and not s.applies() and "did not run" in (r.stdout + r.stderr)
                  and r2.returncode == 0 and len(halts) == 1 and "refused before apply" in halts[0]["body"]
                  and "apply outcome uncertain" not in halts[0]["body"] and "the apply ran" not in halts[0]["body"],
                  f"an_apply_that_fails_before_terraform_{name}_says_refused_before_apply",
                  f"apply exit {r.returncode}, applies {s.applies()}, halt exit {r2.returncode}: {halts} {r.stdout}{r.stderr}{r2.stderr}")
        s = Sandbox(tmp, "preflight-init")
        s.queue(SAFE, EMPTY)
        s.run("plan", str(summary))
        r = s.run("apply", str(summary), env={"FAKE_INIT_FAIL": "1"})
        r2 = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r.returncode != 0 and not s.applies() and "did not run" in (r.stdout + r.stderr)
              and r2.returncode == 0 and len(halts) == 1 and "refused before apply" in halts[0]["body"]
              and "apply outcome uncertain" not in halts[0]["body"] and "the apply ran" not in halts[0]["body"],
              "an_apply_that_fails_at_terraform_init_says_refused_before_apply",
              f"apply exit {r.returncode}, applies {s.applies()}, halt exit {r2.returncode}: {halts} {r.stdout}{r.stderr}{r2.stderr}")

        s = Sandbox(tmp, "halted")
        s.queue(SAFE, EMPTY)
        state = s.gh()
        state["labels"].append("deploy-halt")
        state["issues"].append({"number": 1, "title": "earlier halt", "labels": ["deploy-halt"], "state": "open", "body": "", "comments": []})
        s.gh_state.write_text(json.dumps(state))
        s.run("plan", str(summary))
        r = s.run("apply", str(summary))
        check(r.returncode != 0 and not s.applies() and "deploy-halt" in (r.stdout + r.stderr), "an_open_deploy_halt_issue_stops_the_apply", f"exit {r.returncode}, applies {s.applies()}: {r.stdout}{r.stderr}")

        s = Sandbox(tmp, "disagree")
        lying = copy.deepcopy(SAFE)
        lying["_exit"] = 0
        s.queue(lying)
        r = s.run("plan", str(summary))
        check(r.returncode not in (0, 3), "terraform_and_the_classifier_disagreeing_is_an_error", f"exit {r.returncode}: {r.stdout}{r.stderr}")

        s = Sandbox(tmp, "plan-error")
        s.queue({"_error": True, "_exit": 1})
        r = s.run("plan", str(summary))
        check(r.returncode not in (0, 3) and not leaks(r.stdout + r.stderr), "a_failed_plan_is_an_error_and_prints_none_of_terraforms_output", f"exit {r.returncode}, leaks {leaks(r.stdout + r.stderr)}")

        s = Sandbox(tmp, "redact")
        s.queue(REDACT)
        seen = ""
        r = s.run("plan", str(summary))
        seen += r.stdout + r.stderr
        ok = r.returncode == 3 and "aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion" in r.stdout and "aws_ecr_repository.services" in r.stdout and "aws_route53_record.host" in r.stdout
        r = s.run("halt", str(summary))
        seen += r.stdout + r.stderr
        s.queue(REDACT)
        r = s.run("drift", str(summary.with_name("drift-summary.txt")))
        seen += r.stdout + r.stderr
        ok = ok and r.returncode == 0
        bodies = json.dumps(s.gh())
        found = leaks(seen + bodies + summary.read_text())
        check(ok and not found and "aws_route53_record.host" in bodies, "no_account_arn_address_or_variable_value_reaches_the_log_or_an_issue",
              f"plan named the addresses: {ok}; leaked {found}")
        dump = (s.config / "pilot-auto" / "plan.json").read_text()
        check(PILOT in dump, "the_private_plan_json_keeps_the_full_plan", "the private plan JSON lost its values")

        s = Sandbox(tmp, "drift")
        drift_summary = s.dir / "drift.txt"
        s.queue(IAM)
        r1 = s.run("drift", str(drift_summary))
        open1 = [i for i in s.gh()["issues"] if "infra-drift" in i["labels"] and i["state"] == "open"]
        s.queue(SAFE)
        r2 = s.run("drift", str(drift_summary))
        open2 = [i for i in s.gh()["issues"] if "infra-drift" in i["labels"] and i["state"] == "open"]
        s.queue(EMPTY)
        r3 = s.run("drift", str(drift_summary))
        all3 = [i for i in s.gh()["issues"] if "infra-drift" in i["labels"]]
        check(r1.returncode == 0 and len(open1) == 1 and "aws_iam_role_policy.writer" in open1[0]["body"], "a_non_empty_daily_plan_opens_one_infra_drift_issue", f"exit {r1.returncode}: {open1} {r1.stdout}{r1.stderr}")
        check(r2.returncode == 0 and len(open2) == 1 and open2[0]["number"] == open1[0]["number"] and "aws_cloudwatch_metric_alarm" in open2[0]["body"],
              "a_second_non_empty_daily_plan_updates_the_same_issue", f"exit {r2.returncode}: {open2} {r2.stdout}{r2.stderr}")
        check(r3.returncode == 0 and len(all3) == 1 and all3[0]["state"] == "closed", "an_empty_daily_plan_closes_the_infra_drift_issue", f"exit {r3.returncode}: {all3} {r3.stdout}{r3.stderr}")
        check(not s.applies(), "the_daily_plan_never_applies", f"applies {s.applies()}")

        s = Sandbox(tmp, "halt")
        s.queue(REPLACE)
        s.run("plan", str(summary))
        r1 = s.run("halt", str(summary))
        r2 = s.run("halt", str(summary))
        halts = [i for i in s.gh()["issues"] if "deploy-halt" in i["labels"]]
        check(r1.returncode == 0 and r2.returncode == 0 and len(halts) == 1 and "aws_eip.exchange" in halts[0]["body"] and len(halts[0]["comments"]) == 1,
              "a_stop_opens_one_deploy_halt_issue_and_comments_on_it_after", f"exits {r1.returncode} {r2.returncode}: {halts} {r1.stderr}{r2.stderr}")

        s = Sandbox(tmp, "no-gh", path_without=("gh",))
        s.queue(IAM)
        r = s.run("drift", str(summary))
        check(r.returncode != 0 and "gh" in r.stderr, "drift_fails_hard_without_gh", f"exit {r.returncode}: {r.stderr}")
        s = Sandbox(tmp, "no-gh-apply", path_without=("gh",))
        s.queue(SAFE, EMPTY)
        s.run("plan", str(summary))
        r = s.run("apply", str(summary))
        check(r.returncode != 0 and not s.applies(), "apply_fails_hard_without_gh", f"exit {r.returncode}, applies {s.applies()}")
        s = Sandbox(tmp, "no-terraform", path_without=("terraform",))
        s.queue(EMPTY)
        r = s.run("plan", str(summary))
        check(r.returncode not in (0, 3), "plan_fails_hard_without_terraform", f"exit {r.returncode}")

        wf = yaml.load(WORKFLOW.read_text(), Loader=yaml.SafeLoader)
        on = wf.get("on", wf.get(True))
        check(set(on) == {"push", "schedule"} and on["push"].get("branches") == ["main"]
              and sorted(on["push"].get("paths", [])) == ["deploy/aws/pilot-tf.sh", "deploy/aws/terraform/**"] and isinstance(on.get("schedule"), list),
              "the_workflow_runs_on_push_to_main_touching_terraform_and_daily_never_for_pull_requests", f"on is {on!r}")
        check(wf.get("permissions") == {"contents": "read"}, "the_workflow_grants_contents_read_at_the_top", f"{wf.get('permissions')!r}")
        conc = wf.get("concurrency") or {}
        check(conc.get("group") == "deploy-pilot" and conc.get("cancel-in-progress") is False, "the_workflow_shares_the_deploy_pilot_queue_without_cancelling", f"{conc!r}")
        jobs = wf.get("jobs") or {}
        check(jobs and all(j.get("runs-on") == "fbx-deploy" for j in jobs.values()), "every_job_runs_on_the_fbx_deploy_runner_alone", f"{[j.get('runs-on') for j in jobs.values()]}")
        check(jobs and all(j.get("permissions") == {"contents": "read", "issues": "write"} for j in jobs.values()), "every_job_asks_only_for_contents_read_and_issues_write",
              f"{[j.get('permissions') for j in jobs.values()]}")
        uses = [st["uses"] for j in jobs.values() for st in j.get("steps", []) if "uses" in st]
        check(uses and all(SHA.fullmatch(u.partition("@")[2]) for u in uses), "every_action_is_pinned_by_sha", f"{uses}")
        runs = {j_id: [str(st.get("run", "")).strip() for st in j.get("steps", []) if "run" in st] for j_id, j in jobs.items()}
        push = [j for j in jobs.values() if "push" in str(j.get("if", ""))]
        daily = [j for j in jobs.values() if "schedule" in str(j.get("if", ""))]
        push_runs = [str(st.get("run", "")) for j in push for st in j.get("steps", []) if "run" in st]
        push_ifs = [str(st.get("if", "")) for j in push for st in j.get("steps", []) if "tf-auto.sh halt" in str(st.get("run", ""))]
        check(len(push) == 1 and [r.split()[1] if len(r.split()) > 1 else r for r in push_runs if "tf-auto.sh" in r] == ["plan", "apply", "halt"] and push_ifs == ["failure()"],
              "a_push_plans_applies_and_opens_a_halt_issue_on_failure", f"{runs}")
        daily_runs = [str(st.get("run", "")) for j in daily for st in j.get("steps", []) if "run" in st]
        check(len(daily) == 1 and [r.split()[1] for r in daily_runs if "tf-auto.sh" in r] == ["drift"], "the_schedule_runs_the_drift_plan_only", f"{runs}")

        r = subprocess.run([sys.executable, "-I", str(CI_JOBS), str(WORKFLOW)], capture_output=True, text=True, timeout=60)
        check(r.returncode == 0, "ci_jobs_takes_the_infra_workflow", f"{r.stdout}{r.stderr}")
        text = WORKFLOW.read_text()
        plants = {
            "a pull_request trigger": text.replace("  schedule:\n", "  pull_request:\n  schedule:\n", 1),
            "the runner's label with self-hosted": text.replace("runs-on: fbx-deploy", "runs-on: [self-hosted, fbx-deploy]", 1),
            "another concurrency group": text.replace("group: deploy-pilot", "group: infra-pilot", 1),
            "a cancelling queue": text.replace("cancel-in-progress: false", "cancel-in-progress: true", 1),
            "an action on a tag": re.sub(r"actions/checkout@[0-9a-f]{40}", "actions/checkout@v4", text, count=1),
            "write-all at the top": text.replace("permissions:\n  contents: read\n", "permissions: write-all\n", 1),
        }
        for what, planted in plants.items():
            if planted == text:
                check(False, f"ci_jobs_refuses {what}", "the plant changes nothing")
                continue
            d = Path(tmp) / "plant" / re.sub(r"\W+", "-", what)
            d.mkdir(parents=True)
            (d / "infra-pilot.yml").write_text(planted)
            r = subprocess.run([sys.executable, "-I", str(CI_JOBS), str(d / "infra-pilot.yml")], capture_output=True, text=True, timeout=60)
            check(r.returncode != 0, f"ci_jobs_refuses {what}", "taken")
        d = Path(tmp) / "plant" / "elsewhere"
        d.mkdir(parents=True)
        (d / "nightly.yml").write_text(text)
        r = subprocess.run([sys.executable, "-I", str(CI_JOBS), str(d / "nightly.yml")], capture_output=True, text=True, timeout=60)
        check(r.returncode != 0 and "fbx-deploy" in r.stdout, "ci_jobs_refuses_the_fbx_deploy_label_in_any_other_workflow", f"exit {r.returncode}: {r.stdout}")

    for f in fails:
        print(f"FAIL {f}")
    if fails:
        sys.exit(f"{len(fails)} failed")
    for p in passes:
        print(f"PASS {p}")


if __name__ == "__main__":
    main()
