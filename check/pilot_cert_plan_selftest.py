import copy
import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "pilot_cert_plan.py"
RECORDED = ROOT / "check" / "fixtures" / "pilot_cert_plan.json"


def run(plan, *flags):
    with tempfile.NamedTemporaryFile("w", suffix=".json") as f:
        json.dump(plan, f)
        f.flush()
        return subprocess.run([sys.executable, "-I", str(CHECK), *flags, f.name], capture_output=True, text=True)


def change(plan, address):
    for c in plan["resource_changes"]:
        if c["address"] == address:
            return c
    sys.exit(f"FAIL: the recorded plan has no {address}")


def data(plan, address):
    for r in plan["prior_state"]["values"]["root_module"]["resources"]:
        if r["address"] == address:
            return r
    sys.exit(f"FAIL: the recorded plan's prior state has no {address}")


def after(address, **values):
    return lambda p: change(p, address)["change"]["after"].update(values)


def unlisted(p):
    extra = copy.deepcopy(change(p, "aws_instance.cert_custody"))
    extra["address"], extra["name"] = "aws_instance.second", "second"
    p["resource_changes"].append(extra)


def acts(address, actions):
    return lambda p: change(p, address)["change"].update(actions=actions)


def later(p):
    p["prior_state"]["values"]["root_module"]["resources"].append({"address": "aws_ebs_volume.data", "mode": "managed", "type": "aws_ebs_volume", "name": "data", "values": {}})


def as_destroy(p):
    later(p)
    for c in p["resource_changes"]:
        c["change"]["before"], c["change"]["after"], c["change"]["actions"] = c["change"]["after"], None, ["delete"]


def main():
    for path in (CHECK, RECORDED):
        if not path.is_file():
            sys.exit(f"FAIL: {path.relative_to(ROOT)} is missing")
    recorded = json.loads(RECORDED.read_text())
    good = run(recorded)
    if good.returncode != 0 or "PASS: the first apply plan" not in good.stdout or "25 to change" not in good.stdout:
        sys.exit(f"FAIL: the checker refused the recorded first-apply plan of deploy/pilot-cert/terraform:\n{good.stdout}{good.stderr}")
    cases = {
        "the attachment naming the mainnet instance": (after("aws_volume_attachment.data", instance_id="i-011bee10bcf21df2a"), "i-011bee10bcf21df2a (the mainnet node's instance)", []),
        "the attachment naming the mainnet node volume": (after("aws_volume_attachment.data", volume_id="vol-0f0ed20744403daa4"), "vol-0f0ed20744403daa4 (the mainnet node's volume)", []),
        "a volume made from the mainnet root volume's id": (after("aws_ebs_volume.data", snapshot_id="vol-0c6a3fa453d1ca42c"), "vol-0c6a3fa453d1ca42c (the mainnet instance's root volume)", []),
        "the 9443 rule from the mainnet group": (after("aws_vpc_security_group_ingress_rule.exchange_custody", referenced_security_group_id="sg-0ea24d29a70adb1f7"), "sg-0ea24d29a70adb1f7 (the mainnet instance's security group)", []),
        "the group in the mainnet VPC": (after("aws_security_group.cert_custody", vpc_id="vpc-04009861869db1b8c"), "vpc-04009861869db1b8c (the mainnet node's VPC)", []),
        "the instance in the mainnet subnet": (after("aws_instance.cert_custody", subnet_id="subnet-0977919a4dcb0a936"), "subnet-0977919a4dcb0a936 (the mainnet node's subnet)", []),
        "the policy on the mainnet role": (after("aws_iam_role_policy_attachment.session_manager", role="fbx-pilot-custody"), "'fbx-pilot-custody' (the mainnet instance's role", []),
        "the instance on the mainnet profile": (after("aws_instance.cert_custody", iam_instance_profile="arn:aws:iam::688090942172:instance-profile/fbx-pilot-custody"), "instance-profile/fbx-pilot-custody", []),
        "the exchange group read as the mainnet group": (lambda p: data(p, "data.aws_security_group.exchange")["values"].update(id="sg-0ea24d29a70adb1f7"), "data.aws_security_group.exchange reads sg-0ea24d29a70adb1f7", []),
        "a mainnet id in the before of a destroy": (lambda p: (as_destroy(p), change(p, "aws_volume_attachment.data")["change"]["before"].update(instance_id="i-011bee10bcf21df2a")), "aws_volume_attachment.data holds i-011bee10bcf21df2a", ["--destroy"]),
        "an address outside the module's list": (unlisted, "aws_instance.second is not one of this module's listed resources", []),
        "an update on a first apply": (acts("aws_instance.cert_custody", ["update"]), "aws_instance.cert_custody would update on a first apply", []),
        "a read on a first apply": (acts("aws_ecr_repository.custody", ["read"]), "aws_ecr_repository.custody would read on a first apply", []),
        "a replacement of the data volume": (lambda p: (later(p), acts("aws_ebs_volume.data", ["delete", "create"])(p)), "aws_ebs_volume.data would be deleted", []),
        "a create in a destroy plan": (lambda p: (as_destroy(p), acts("aws_instance.cert_custody", ["create"])(p)), "aws_instance.cert_custody would create in a destroy plan", ["--destroy"]),
        "a provider that allows another account": (lambda p: p["configuration"]["provider_config"]["aws"]["expressions"]["allowed_account_ids"].update(constant_value=["688090942172", "123456789012"]), "does not allow only 688090942172", []),
        "a plan that changes nothing": (lambda p: [c["change"].update(actions=["no-op"]) for c in p["resource_changes"]], "the plan changes no resource", []),
    }
    for name, (plant, expected, flags) in cases.items():
        plan = copy.deepcopy(recorded)
        plant(plan)
        r = run(plan, *flags)
        if r.returncode == 0 or expected not in r.stdout:
            sys.exit(f"FAIL: the checker accepted {name}, or refused it for another reason (wanted {expected!r}):\n{r.stdout}{r.stderr}")
    accepted = {
        "a later apply that updates the instance": (lambda p: (later(p), acts("aws_instance.cert_custody", ["update"])(p)), [], "PASS: the apply plan"),
        "a destroy plan of this module's resources": (as_destroy, ["--destroy"], "PASS: the destroy plan"),
    }
    for name, (plant, flags, expected) in accepted.items():
        plan = copy.deepcopy(recorded)
        plant(plan)
        r = run(plan, *flags)
        if r.returncode != 0 or expected not in r.stdout:
            sys.exit(f"FAIL: the checker refused {name}:\n{r.stdout}{r.stderr}")
    print(f"PASS T.6 cert_plan_check_refuses_every_mainnet_id_and_an_unlisted_address: the recorded first-apply plan passes; refused: {', '.join(cases)}; accepted: {', '.join(accepted)}")


if __name__ == "__main__":
    main()
