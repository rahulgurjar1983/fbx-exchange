import argparse
import fnmatch
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PINS = ROOT / "check" / "fixtures" / "aws_managed_policies"
ACCOUNT = "688090942172"
REGION = "us-east-1"
PARAMETER = f"arn:aws:ssm:{REGION}:{ACCOUNT}:parameter"
MAY_READ = {"fbx-pilot-cert-custody": f"{PARAMETER}/fbx-pilot/cert/testnet4-wallet-passphrase"}
READS = ("ssm:GetParameter", "ssm:GetParameters", "ssm:GetParametersByPath", "ssm:GetParameterHistory")
LISTS = ("ssm:DescribeParameters",)
PROBES = (f"{PARAMETER}/fbx-pilot/hot/testnet4-wallet-passphrase", f"{PARAMETER}/fbx-pilot/cert/other", f"{PARAMETER}/fbx-pilot/cert/testnet4-wallet-passphrase-old",
          f"{PARAMETER}/fbx-pilot/cert", f"{PARAMETER}/fbx-pilot", f"{PARAMETER}/other",
          f"arn:aws:ssm:us-west-2:{ACCOUNT}:parameter/fbx-pilot/cert/testnet4-wallet-passphrase")
KNOWN = {"aws_iam_role", "aws_iam_role_policy", "aws_iam_role_policy_attachment", "aws_iam_policy", "aws_iam_instance_profile", "aws_iam_user",
         "aws_iam_user_policy", "aws_iam_user_policy_attachment", "aws_iam_access_key"}
PRINCIPALS = {"aws_iam_role": ("role", "aws_iam_role_policy", "aws_iam_role_policy_attachment"),
              "aws_iam_user": ("user", "aws_iam_user_policy", "aws_iam_user_policy_attachment")}
OFFLINE = {"AWS_CONFIG_FILE": "/dev/null", "AWS_SHARED_CREDENTIALS_FILE": "/dev/null", "AWS_EC2_METADATA_DISABLED": "true", "TF_IN_AUTOMATION": "1"}


class CannotJudge(Exception):
    pass


UNKNOWN = "(known after apply)"


def listed(value):
    return value if isinstance(value, list) else [value]


def matches(patterns, value, fold):
    for p in listed(patterns):
        if "${" in p:
            raise CannotJudge(f"the pattern {p!r} holds a policy variable")
        if fnmatch.fnmatchcase(value.lower() if fold else value, p.lower() if fold else p):
            return True
    return False


def applies(statement, action, resource):
    if ("Action" in statement) == ("NotAction" in statement) or ("Resource" in statement) == ("NotResource" in statement):
        raise CannotJudge(f"a statement without exactly one of Action/NotAction and Resource/NotResource: {statement}")
    if "Principal" in statement or "NotPrincipal" in statement:
        raise CannotJudge(f"an identity policy statement with a principal: {statement}")
    hit = matches(statement["Action"], action, True) if "Action" in statement else not matches(statement["NotAction"], action, True)
    if hit:
        hit = matches(statement["Resource"], resource, False) if "Resource" in statement else not matches(statement["NotResource"], resource, False)
    if hit and "Condition" in statement:
        raise CannotJudge(f"a statement that matches {action} on {resource} holds a Condition: {statement}")
    return hit


def decide(documents, action, resource):
    allowed = False
    for source, doc in documents:
        for statement in listed(doc.get("Statement", [])):
            if not applies(statement, action, resource):
                continue
            if statement.get("Effect") == "Deny":
                return "explicitDeny"
            if statement.get("Effect") != "Allow":
                raise CannotJudge(f"{source} has a statement whose Effect is {statement.get('Effect')!r}")
            allowed = True
    return "allowed" if allowed else "implicitDeny"


def pinned(arn):
    path = PINS / f"{arn.rsplit('/', 1)[-1]}.json"
    if not arn.startswith("arn:aws:iam::aws:policy/") or not path.is_file():
        return None
    pin = json.loads(path.read_text())
    return pin if pin.get("arn") == arn else None


def role_documents(state, role):
    values = role["values"]
    field, inline_kind, attach_kind = PRINCIPALS[role["type"]]
    keys = {values.get("name"), values.get("id"), values.get("arn")} - {None}
    customer = {r["values"].get("arn"): r for r in state["resources"] if r["type"] == "aws_iam_policy"}
    docs = []
    for r in state["resources"]:
        v = r.get("values") or {}
        if r["type"] == inline_kind and v.get(field) in keys:
            if v.get("policy") == UNKNOWN:
                raise CannotJudge(f"{r['address']}'s policy is known only after apply")
            docs.append((r["address"], json.loads(v["policy"])))
    for block in values.get("inline_policy") or []:
        if block.get("policy"):
            docs.append((f"{role['address']} inline_policy {block.get('name')}", json.loads(block["policy"])))
    arns = [(r["address"], r["values"]["policy_arn"]) for r in state["resources"] if r["type"] == attach_kind and r["values"].get(field) in keys]
    arns += [(f"{role['address']} managed_policy_arns", a) for a in values.get("managed_policy_arns") or []]
    for where, arn in arns:
        if arn == UNKNOWN:
            raise CannotJudge(f"{where}'s policy_arn is known only after apply")
        if arn in customer:
            docs.append((f"{where} {arn}", json.loads(customer[arn]["values"]["policy"])))
            continue
        pin = pinned(arn)
        if pin is None:
            raise CannotJudge(f"{where} attaches {arn}, which has no pinned copy in {PINS.relative_to(ROOT)} and no aws_iam_policy in this state")
        docs.append((f"{where} {arn} {pin['version_id']}", pin["document"]))
    return docs


def judge_state(state):
    passed, failed = [], []
    resources = [r for r in state["resources"] if r.get("mode") == "managed"]
    state = {"resources": resources}
    for r in resources:
        if r["type"].startswith("aws_iam_") and r["type"] not in KNOWN:
            failed.append(f"{r['address']}: cannot judge {r['type']}, an IAM kind this check does not read")
    roles = [r for r in resources if r["type"] in PRINCIPALS]
    for kind, (field, inline_kind, attach_kind) in PRINCIPALS.items():
        keys = {k for r in roles if r["type"] == kind for k in (r["values"].get("name"), r["values"].get("id"), r["values"].get("arn")) if k}
        for r in resources:
            if r["type"] not in (inline_kind, attach_kind):
                continue
            if r["values"].get(field) == UNKNOWN:
                failed.append(f"{r['address']}: cannot judge: its {field} is known only after apply")
            elif r["values"].get(field) not in keys:
                failed.append(f"{r['address']} binds no {field} in this state ({r['values'].get(field)!r})")
    for role in roles:
        name = role["values"].get("name")
        own = MAY_READ.get(name)
        try:
            docs = role_documents(state, role)
            wrong = []
            for action in READS:
                for resource in PROBES:
                    got = decide(docs, action, resource)
                    if got == "allowed":
                        wrong.append(f"{action} on {resource} is allowed")
            for action in LISTS:
                if decide(docs, action, "*") == "allowed":
                    wrong.append(f"{action} on * is allowed")
            if own:
                got = decide(docs, "ssm:GetParameter", own)
                if got != "allowed":
                    wrong.append(f"ssm:GetParameter on {own} is {got}, not allowed")
                for action in READS[2:]:
                    if decide(docs, action, own) == "allowed":
                        wrong.append(f"{action} on {own} is allowed")
        except CannotJudge as e:
            failed.append(f"{name}: cannot judge: {e}")
            continue
        sources = ", ".join(s for s, _ in docs) or "no policy"
        if wrong:
            failed.append(f"{name} ({sources}): {'; '.join(wrong)}")
        else:
            passed.append(f"{name}: {'reads ' + own + ' alone' if own else 'reads no parameter'} ({sources})")
    return passed, failed


def module_states(module):
    if shutil.which("terraform") is None:
        sys.exit("FAIL T.4b: terraform is required")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("AWS_", "TF_"))} | OFFLINE
    for args in (["init", "-backend=false", "-input=false", "-lockfile=readonly", "-no-color"], ["test", "-json", "-verbose", "-no-color"]):
        r = subprocess.run(["terraform", f"-chdir={module}", *args], capture_output=True, text=True, timeout=900, env=env, check=False)
        if r.returncode != 0:
            sys.exit(f"FAIL T.4b: terraform {args[0]} in {module} exited {r.returncode}: {(r.stdout + r.stderr)[-600:]}")
    states = []
    for line in r.stdout.splitlines():
        message = json.loads(line)
        if message.get("type") == "test_state":
            states.append({"resources": message["test_state"].get("root_module", {}).get("resources", [])})
        elif message.get("type") == "test_plan":
            states.append({"resources": planned(message["test_plan"])})
    return states


def planned(plan):
    resources = []
    for change in plan.get("resource_changes", []):
        if change.get("mode") != "managed" or change["change"]["actions"] == ["delete"]:
            continue
        values = dict(change["change"].get("after") or {})
        unknown = change["change"].get("after_unknown") or {}
        for key in ("policy", "policy_arn", "role", "user"):
            if unknown.get(key):
                values[key] = UNKNOWN
        if change["type"] == "aws_iam_role":
            for key in ("inline_policy", "managed_policy_arns"):
                if unknown.get(key):
                    values[key] = []
        resources.append({"address": change["address"], "type": change["type"], "mode": "managed", "values": values})
    return resources


def aws(*args):
    r = subprocess.run(["aws", *args], capture_output=True, text=True, timeout=300, check=False)
    if r.returncode != 0:
        sys.exit(f"FAIL T.4b live: aws {' '.join(args[:2])} exited {r.returncode}: {r.stderr.strip()[-300:]}")
    return r.stdout.strip()


def live():
    if shutil.which("aws") is None:
        sys.exit("FAIL T.4b live: aws is required")
    account = aws("sts", "get-caller-identity", "--query", "Account", "--output", "text")
    if account != ACCOUNT:
        sys.exit(f"FAIL T.4b live: these AWS credentials are account {account}, not the pilot's {ACCOUNT}; use AWS_PROFILE=fbx-pilot")
    for path in sorted(PINS.glob("*.json")):
        pin = json.loads(path.read_text())
        version = aws("iam", "get-policy", "--policy-arn", pin["arn"], "--query", "Policy.DefaultVersionId", "--output", "text")
        if version != pin["version_id"]:
            sys.exit(f"FAIL T.4b live: {pin['arn']} has default version {version}, not the pinned {pin['version_id']}; read it, re-pin and re-judge")
        document = json.loads(aws("iam", "get-policy-version", "--policy-arn", pin["arn"], "--version-id", version, "--query", "PolicyVersion.Document", "--output", "json"))
        if document != pin["document"]:
            sys.exit(f"FAIL T.4b live: {pin['arn']} {version}'s document differs from {path.relative_to(ROOT)}")
        print(f"PASS T.4b live: {pin['arn']}'s default version is the pinned {version}, document equal")


def main():
    parser = argparse.ArgumentParser(description="T.4b (plan 1zb): every role's whole policy set, managed policies by their pinned documents, reads only the parameter it may.")
    parser.add_argument("--live", action="store_true", help="first prove each pinned managed policy is AWS's default version (read-only calls)")
    parser.add_argument("modules", nargs="+")
    args = parser.parse_args()
    if args.live:
        live()
    failed_any = False
    for module in args.modules:
        states = module_states(Path(module).resolve())
        if not states:
            sys.exit(f"FAIL T.4b: terraform test in {module} gave no state")
        lines, failed = set(), set()
        for state in states:
            p, f = judge_state(state)
            lines.update(p)
            failed.update(f)
        for f in sorted(failed):
            print(f"FAIL T.4b {module}: {f}")
        if failed:
            failed_any = True
        else:
            print(f"PASS T.4b {module}: {len(states)} terraform test states; " + "; ".join(sorted(lines)))
    sys.exit(1 if failed_any else 0)


if __name__ == "__main__":
    main()
