import json
import re
import sys

PILOT_ACCOUNT = "688090942172"
TAG = ("fbx-env", "pilot")
MAINNET = {
    "i-011bee10bcf21df2a": "the mainnet node's instance",
    "vol-0f0ed20744403daa4": "the mainnet node's volume",
    "vol-0c6a3fa453d1ca42c": "the mainnet instance's root volume",
    "sg-0ea24d29a70adb1f7": "the mainnet instance's security group",
    "vpc-04009861869db1b8c": "the mainnet node's VPC",
    "subnet-0977919a4dcb0a936": "the mainnet node's subnet",
}
MAINNET_NAME = re.compile(r"(?<![\w-])fbx-pilot-custody(?![\w-])")
ADDRESSES = {
    "aws_security_group.cert_custody",
    "aws_vpc_security_group_ingress_rule.exchange_custody",
    "aws_iam_role.cert_custody",
    "aws_iam_role_policy_attachment.session_manager",
    "aws_iam_role_policy.cert_custody",
    "aws_iam_instance_profile.cert_custody",
    "aws_key_pair.cert_custody",
    "aws_instance.cert_custody",
    "aws_ebs_volume.data",
    "aws_volume_attachment.data",
    "aws_ecr_repository.custody",
    "aws_cloudwatch_log_group.measure",
    "aws_cloudwatch_log_group.service",
    "aws_cloudwatch_log_metric_filter.blocks",
    "aws_cloudwatch_log_metric_filter.prune_height",
    "aws_cloudwatch_log_metric_filter.healthy",
    "aws_cloudwatch_log_metric_filter.cert_days",
    "aws_cloudwatch_log_metric_filter.unlock",
    "aws_cloudwatch_log_metric_filter.page",
    "aws_cloudwatch_metric_alarm.disk",
    "aws_cloudwatch_metric_alarm.measure_missing",
    "aws_cloudwatch_metric_alarm.prune[0]",
    "aws_cloudwatch_metric_alarm.health",
    "aws_cloudwatch_metric_alarm.page",
    "aws_cloudwatch_metric_alarm.cert_expiry",
    "aws_cloudwatch_metric_alarm.unlock",
    "aws_cloudwatch_metric_alarm.health[0]",
    "aws_cloudwatch_metric_alarm.cert_expiry[0]",
    "aws_cloudwatch_metric_alarm.unlock[0]",
}
MOVES = {f"aws_cloudwatch_metric_alarm.{a}": f"aws_cloudwatch_metric_alarm.{a}[0]" for a in ("health", "cert_expiry", "unlock")}
RETIRABLE = {f"aws_cloudwatch_metric_alarm.{a}{i}" for a in ("health", "cert_expiry", "unlock") for i in ("", "[0]")}
OURS = {"fbx-env": "pilot", "fbx-part": "cert-custody"}
ROLE = "fbx-pilot-cert-custody"
LOG_GROUPS = {"fbx-pilot-cert-node-measure", "fbx-pilot-cert-custody-service"}
EXCHANGE_GROUP = "sg-0907e29bfc5fb2cbf"
USAGE = "usage: deploy/pilot-cert/tf.sh show -json | python3 -I check/pilot_cert_plan.py [--destroy] [plan.json]"


def strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for v in value.values():
            yield from strings(v)
    elif isinstance(value, list):
        for v in value:
            yield from strings(v)


def mainnet_hits(value):
    hits = []
    for s in strings(value):
        hits += [f"{ident} ({what})" for ident, what in MAINNET.items() if ident in s]
        if MAINNET_NAME.search(s):
            hits.append(f"{s!r} (the mainnet instance's role, profile or group fbx-pilot-custody)")
    return sorted(set(hits))


def state_values(plan, address):
    for r in (plan.get("prior_state") or {}).get("values", {}).get("root_module", {}).get("resources", []):
        if r.get("mode") == "managed" and r.get("address") == address:
            return r.get("values") or {}
    return None


def tagged_ours(values):
    tags = values.get("tags_all") if isinstance(values, dict) else None
    return isinstance(tags, dict) and all(tags.get(k) == v for k, v in OURS.items())


def state_id(plan, address):
    values = state_values(plan, address)
    if values and tagged_ours(values) and isinstance(values.get("id"), str) and values["id"]:
        return values["id"]
    return None


def prior_id(plan, address, before, previous=None):
    if not isinstance(before, dict):
        return None, None
    found = before.get("id")
    held = state_values(plan, address)
    if held is None and previous is not None:
        held = state_values(plan, previous)
    if not isinstance(found, str) or not found or held is None or not isinstance(held.get("id"), str) or not held["id"]:
        return None, None
    return found, held["id"]


def owned(plan, kind, before):
    if not isinstance(before, dict):
        return False
    if kind == "aws_cloudwatch_log_metric_filter":
        return before.get("log_group_name") in LOG_GROUPS
    if kind == "aws_iam_role_policy":
        return before.get("role") == ROLE
    if kind == "aws_iam_role_policy_attachment":
        return before.get("role") == ROLE and before.get("policy_arn") == "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore"
    if kind == "aws_volume_attachment":
        instance, volume = state_id(plan, "aws_instance.cert_custody"), state_id(plan, "aws_ebs_volume.data")
        return instance is not None and volume is not None and before.get("instance_id") == instance and before.get("volume_id") == volume
    if kind == "aws_vpc_security_group_ingress_rule" and before.get("security_group_id") != EXCHANGE_GROUP:
        return False
    if "tags_all" not in before:
        return False
    return tagged_ours(before)


def first_apply(plan):
    resources = (plan.get("prior_state") or {}).get("values", {}).get("root_module", {}).get("resources", [])
    return not any(r.get("mode") == "managed" for r in resources)


def problems(plan, destroy):
    found = []
    providers = plan.get("configuration", {}).get("provider_config", {})
    aws = [p for p in providers.values() if p.get("name") == "aws"]
    if not aws:
        found.append("the plan has no aws provider configuration")
    for p in aws:
        where = f"provider {p.get('full_name', 'aws')}{'.' + p['alias'] if p.get('alias') else ''}"
        expressions = p.get("expressions", {})
        if expressions.get("allowed_account_ids", {}).get("constant_value") != [PILOT_ACCOUNT]:
            found.append(f"{where} does not allow only {PILOT_ACCOUNT}")
        tags = [t.get("tags", {}).get("constant_value") for t in expressions.get("default_tags", [])]
        if not any(isinstance(t, dict) and t.get(TAG[0]) == TAG[1] for t in tags):
            found.append(f"{where} does not tag {TAG[0]}={TAG[1]} by default")
    changes = plan.get("resource_changes", [])
    for c in changes:
        address = c.get("address", "?")
        change = c.get("change", {})
        hits = mainnet_hits([change.get("before"), change.get("after")])
        if hits:
            found.append(f"{address} holds {', '.join(hits)}")
    for r in (plan.get("prior_state") or {}).get("values", {}).get("root_module", {}).get("resources", []):
        hits = mainnet_hits(r.get("values"))
        if hits:
            found.append(f"{r.get('address', '?')} reads {', '.join(hits)}")
    managed = [c for c in changes if c.get("mode") == "managed"]
    first = first_apply(plan)
    acting, moves = [], []
    for c in managed:
        address = c.get("address", "?")
        actions = c.get("change", {}).get("actions", [])
        previous = c.get("previous_address")
        if address not in ADDRESSES:
            found.append(f"{address} is not one of this module's listed resources")
        if previous is not None and previous != address:
            if MOVES.get(previous) != address:
                found.append(f"{address} moved from {previous}, which is not one of this module's moves")
                previous = None
            else:
                moves.append(f"{previous} -> {address}")
        if actions == ["no-op"]:
            continue
        acting.append(c)
        if "update" in actions or "delete" in actions:
            prior = c.get("change", {}).get("before")
            seen, held = prior_id(plan, address, prior, previous)
            if seen is None:
                found.append(f"{address}'s prior identity is unknown (no id in its prior object, or none this state holds at that address), so it may not be updated or deleted")
            elif seen != held:
                found.append(f"{address}'s prior id {seen!r} is not the id this state holds there ({held!r}), so it may not be updated or deleted")
            elif not owned(plan, c.get("type", address.split(".")[0]), prior):
                found.append(f"{address} is not this module's own (its prior tags or parent ids), so it may not be updated or deleted")
        if destroy:
            if actions != ["delete"]:
                found.append(f"{address} would {'/'.join(actions)} in a destroy plan, which may only delete")
        elif "delete" in actions and not (actions == ["delete"] and address in RETIRABLE):
            found.append(f"{address} would be deleted ({'/'.join(actions)})")
        elif first and actions != ["create"]:
            found.append(f"{address} would {'/'.join(actions)} on a first apply, which may only create")
    if not acting and not moves:
        found.append("the plan changes no resource")
    return found, acting, first, sorted(moves)


def main():
    args = sys.argv[1:]
    destroy = "--destroy" in args
    args = [a for a in args if a != "--destroy"]
    if len(args) > 1 or any(a.startswith("-") for a in args):
        sys.exit(USAGE)
    try:
        text = open(args[0]).read() if args else sys.stdin.read()
        plan = json.loads(text)
    except (OSError, json.JSONDecodeError) as e:
        sys.exit(f"FAIL: the plan cannot be read: {e}")
    if not isinstance(plan, dict):
        sys.exit("FAIL: the plan is not a JSON object")
    found, acting, first, moves = problems(plan, destroy)
    for p in found:
        print(f"FAIL: {p}")
    if found:
        sys.exit(1)
    kind = "destroy" if destroy else ("first apply" if first else "apply")
    print(f"PASS: the {kind} plan is account {PILOT_ACCOUNT}'s alone, names no mainnet instance, volume, group, VPC, subnet, role or profile, and touches only this module's listed resources; {len(acting)} to change{'; moved: ' + ', '.join(moves) if moves else ''}")


if __name__ == "__main__":
    main()
