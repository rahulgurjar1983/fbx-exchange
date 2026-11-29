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


def data_state(plan, address):
    for r in plan["prior_state"]["values"]["root_module"]["resources"]:
        if r["address"] == address:
            return r
    sys.exit(f"FAIL: the planted prior state has no {address}")


def after(address, **values):
    return lambda p: change(p, address)["change"]["after"].update(values)


def unlisted(p):
    extra = copy.deepcopy(change(p, "aws_instance.cert_custody"))
    extra["address"], extra["name"] = "aws_instance.second", "second"
    p["resource_changes"].append(extra)


def acts(address, actions):
    return lambda p: change(p, address)["change"].update(actions=actions)


OURS = {"fbx-env": "pilot", "fbx-part": "cert-custody"}
STATE_INSTANCE = "i-0c0ffee0c0ffee0c0"
STATE_VOLUME = "vol-0c0ffee0c0ffee0c0"


STATE_IDS = {"aws_instance.cert_custody": STATE_INSTANCE, "aws_ebs_volume.data": STATE_VOLUME}


def later(p):
    for c in p["resource_changes"]:
        before = copy.deepcopy(c["change"]["after"])
        before["id"] = STATE_IDS.get(c["address"], f"fbx-test-id-{c['address']}")
        if c["type"] in ("aws_iam_role_policy", "aws_iam_role_policy_attachment"):
            before["role"] = "fbx-pilot-cert-custody"
        if c["type"] == "aws_volume_attachment":
            before.update(instance_id=STATE_INSTANCE, volume_id=STATE_VOLUME)
        c["change"]["before"] = before
        p["prior_state"]["values"]["root_module"]["resources"].append(
            {"address": c["address"], "mode": "managed", "type": c["type"], "name": c["name"], "values": copy.deepcopy(before)})


def as_destroy(p):
    later(p)
    for c in p["resource_changes"]:
        c["change"]["after"], c["change"]["actions"] = None, ["delete"]


def before(address, **values):
    return lambda p: change(p, address)["change"]["before"].update(values)


def foreign(address, actions, destroy=False, **values):
    def plant(p):
        (as_destroy if destroy else later)(p)
        before(address, **values)(p)
        if not destroy:
            acts(address, actions)(p)
    return plant


def moved(names, actions, prior_at="to"):
    def plant(p):
        later(p)
        for name in names:
            old, new = f"aws_cloudwatch_metric_alarm.{name}", f"aws_cloudwatch_metric_alarm.{name}[0]"
            c = change(p, old)
            c.update(address=new, index=0, previous_address=old)
            c["change"]["actions"] = actions
            if actions == ["delete"]:
                c["change"]["after"] = None
                c["action_reason"] = "delete_because_count_index"
            if prior_at == "to":
                held = data_state(p, old)
                held.update(address=new, index=0)
    return plant


def moved_from(old, new, actions):
    def plant(p):
        later(p)
        c = change(p, new)
        c.update(address=f"{new}[0]", index=0, previous_address=old)
        c["change"]["actions"] = actions
        data_state(p, new).update(address=f"{new}[0]", index=0)
    return plant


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
        "an imported foreign instance updated at the module's address": (foreign("aws_instance.cert_custody", ["update"], tags_all={"Name": "fbx-pilot-exchange", "fbx-env": "pilot"}),
                                                                           "aws_instance.cert_custody is not this module's own", []),
        "an imported foreign group deleted in a destroy plan": (foreign("aws_security_group.cert_custody", None, destroy=True, tags_all={"Name": "default"}),
                                                                "aws_security_group.cert_custody is not this module's own", ["--destroy"]),
        "an update whose prior object has no tags": (lambda p: (later(p), change(p, "aws_ecr_repository.custody")["change"]["before"].pop("tags_all"), acts("aws_ecr_repository.custody", ["update"])(p)),
                                                     "aws_ecr_repository.custody is not this module's own", []),
        "an update with no prior object": (lambda p: (later(p), change(p, "aws_key_pair.cert_custody")["change"].update(before=None), acts("aws_key_pair.cert_custody", ["update"])(p)),
                                           "aws_key_pair.cert_custody's prior identity is unknown", []),
        "the 9443 rule moved onto another group": (foreign("aws_vpc_security_group_ingress_rule.exchange_custody", ["update"], security_group_id="sg-0aaaaaaaaaaaaaaaa"),
                                                   "aws_vpc_security_group_ingress_rule.exchange_custody is not this module's own", []),
        "a policy on another role updated": (foreign("aws_iam_role_policy.cert_custody", ["update"], role="fbx-pilot-writer"), "aws_iam_role_policy.cert_custody is not this module's own", []),
        "an attachment of another volume deleted": (foreign("aws_volume_attachment.data", None, destroy=True, volume_id="vol-0bbbbbbbbbbbbbbbb"),
                                                    "aws_volume_attachment.data is not this module's own", ["--destroy"]),
        "a metric filter on another log group updated": (foreign("aws_cloudwatch_log_metric_filter.page", ["update"], log_group_name="fbx-pilot-node-measure"),
                                                         "aws_cloudwatch_log_metric_filter.page is not this module's own", []),
        "an attachment when the state's instance is not the module's own": (lambda p: (as_destroy(p), data_state(p, "aws_instance.cert_custody")["values"].update(tags_all={"Name": "other"})),
                                                                            "aws_volume_attachment.data is not this module's own", ["--destroy"]),
        "a tagged prior object with no id": (lambda p: (later(p), change(p, "aws_ecr_repository.custody")["change"]["before"].pop("id"), acts("aws_ecr_repository.custody", ["update"])(p)),
                                             "aws_ecr_repository.custody's prior identity is unknown", []),
        "a tagged prior object at an address this state does not hold": (lambda p: (later(p), p["prior_state"]["values"]["root_module"]["resources"].remove(data_state(p, "aws_key_pair.cert_custody")),
                                                                                  acts("aws_key_pair.cert_custody", ["update"])(p)),
                                                                         "aws_key_pair.cert_custody's prior identity is unknown", []),
        "a metric filter on its own log group with a foreign id": (foreign("aws_cloudwatch_log_metric_filter.page", ["update"], id="fbx-pilot-node-blocks"),
                                                                   "aws_cloudwatch_log_metric_filter.page's prior id 'fbx-pilot-node-blocks' is not the id this state holds there", []),
        "a metric filter on its own log group with no id": (lambda p: (later(p), change(p, "aws_cloudwatch_log_metric_filter.blocks")["change"]["before"].pop("id"), acts("aws_cloudwatch_log_metric_filter.blocks", ["update"])(p)),
                                                            "aws_cloudwatch_log_metric_filter.blocks's prior identity is unknown", []),
        "a role policy on its own role with a foreign id": (foreign("aws_iam_role_policy.cert_custody", ["update"], id="fbx-pilot-cert-custody:fbx-pilot-writer"),
                                                            "aws_iam_role_policy.cert_custody's prior id 'fbx-pilot-cert-custody:fbx-pilot-writer' is not the id this state holds there", []),
        "a role policy on its own role with no id, deleted": (lambda p: (as_destroy(p), change(p, "aws_iam_role_policy.cert_custody")["change"]["before"].pop("id")),
                                                              "aws_iam_role_policy.cert_custody's prior identity is unknown", ["--destroy"]),
        "a later apply that deletes the disk alarm": (lambda p: (later(p), acts("aws_cloudwatch_metric_alarm.disk", ["delete"])(p)), "aws_cloudwatch_metric_alarm.disk would be deleted", []),
        "a replacement of the health alarm": (lambda p: (later(p), acts("aws_cloudwatch_metric_alarm.health", ["delete", "create"])(p)), "aws_cloudwatch_metric_alarm.health would be deleted", []),
        "a foreign alarm deleted at the health alarm's address": (foreign("aws_cloudwatch_metric_alarm.health", ["delete"], tags_all={"Name": "other"}),
                                                                  "aws_cloudwatch_metric_alarm.health is not this module's own", []),
        "an alarm moved to the health alarm's address from another alarm's": (moved_from("aws_cloudwatch_metric_alarm.disk", "aws_cloudwatch_metric_alarm.health", ["update"]),
                                                                              "aws_cloudwatch_metric_alarm.health[0] moved from aws_cloudwatch_metric_alarm.disk, which is not one of this module's moves", []),
        "a moved alarm whose prior object this state holds at neither address": (lambda p: (moved(["health"], ["delete"])(p),
                                                                                            p["prior_state"]["values"]["root_module"]["resources"].remove(data_state(p, "aws_cloudwatch_metric_alarm.health[0]"))),
                                                                                 "aws_cloudwatch_metric_alarm.health[0]'s prior identity is unknown", []),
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
        "a later apply that deletes the three custody alarms until the service runs": (
            lambda p: (later(p), [acts(f"aws_cloudwatch_metric_alarm.{a}", ["delete"])(p) for a in ("health", "cert_expiry", "unlock")]), [], "PASS: the apply plan"),
        "the three custody alarms moved to [0] and deleted, as terraform show -json writes it": (
            moved(["health", "cert_expiry", "unlock"], ["delete"]), [], "moved: aws_cloudwatch_metric_alarm.cert_expiry -> aws_cloudwatch_metric_alarm.cert_expiry[0], "
            "aws_cloudwatch_metric_alarm.health -> aws_cloudwatch_metric_alarm.health[0], aws_cloudwatch_metric_alarm.unlock -> aws_cloudwatch_metric_alarm.unlock[0]"),
        "the health alarm moved to [0] and updated, as terraform show -json writes it": (
            moved(["health"], ["update"]), [], "moved: aws_cloudwatch_metric_alarm.health -> aws_cloudwatch_metric_alarm.health[0]"),
        "the health alarm moved to [0] and deleted, its prior object still at the old address": (
            moved(["health"], ["delete"], prior_at="from"), [], "moved: aws_cloudwatch_metric_alarm.health -> aws_cloudwatch_metric_alarm.health[0]"),
    }
    for name, (plant, flags, expected) in accepted.items():
        plan = copy.deepcopy(recorded)
        plant(plan)
        r = run(plan, *flags)
        if r.returncode != 0 or expected not in r.stdout:
            sys.exit(f"FAIL: the checker refused {name}:\n{r.stdout}{r.stderr}")
    print(f"PASS T.6 cert_plan_check_refuses_every_mainnet_id_an_unlisted_address_and_a_foreign_prior_object: the recorded first-apply plan passes; refused: {', '.join(cases)}; accepted: {', '.join(accepted)}")


if __name__ == "__main__":
    main()
