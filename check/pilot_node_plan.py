import json
import sys

PILOT_ACCOUNT = "688090942172"
TAG = ("fbx-env", "pilot")
NAME_PREFIX = "fbx-pilot"


def problems(plan):
    found = []
    providers = plan.get("configuration", {}).get("provider_config", {})
    aws = [p for p in providers.values() if p.get("name") == "aws"]
    if not aws:
        found.append("the plan has no aws provider configuration")
    for p in aws:
        where = f"provider {p.get('full_name', 'aws')}{'.' + p['alias'] if p.get('alias') else ''}"
        expressions = p.get("expressions", {})
        allowed = expressions.get("allowed_account_ids", {}).get("constant_value")
        if allowed != [PILOT_ACCOUNT]:
            found.append(f"{where} allows accounts {allowed}, not only {PILOT_ACCOUNT}")
        tags = [t.get("tags", {}).get("constant_value") for t in expressions.get("default_tags", [])]
        if not any(isinstance(t, dict) and t.get(TAG[0]) == TAG[1] for t in tags):
            found.append(f"{where} does not tag {TAG[0]}={TAG[1]} by default")
    changes = [c for c in plan.get("resource_changes", []) if c.get("mode") == "managed"]
    if not changes:
        found.append("the plan changes no resource")
    for c in changes:
        address = c.get("address", "?")
        actions = c.get("change", {}).get("actions", [])
        if "delete" in actions:
            found.append(f"{address} would be deleted ({'/'.join(actions)})")
        after = c.get("change", {}).get("after") or {}
        unknown = c.get("change", {}).get("after_unknown") or {}
        if "tags_all" in after or "tags_all" in unknown:
            tags_all = after.get("tags_all")
            if not isinstance(tags_all, dict) or tags_all.get(TAG[0]) != TAG[1]:
                found.append(f"{address} is not tagged {TAG[0]}={TAG[1]}: tags_all {tags_all}")
            elif "Name" in tags_all and not str(tags_all["Name"]).startswith(NAME_PREFIX):
                found.append(f"{address} is named {tags_all['Name']!r}, not {NAME_PREFIX}-*")
    return found, changes


def main():
    if len(sys.argv) > 2:
        sys.exit("usage: deploy/pilot/tf.sh show -json | python3 -I check/pilot_node_plan.py [plan.json]")
    try:
        text = open(sys.argv[1]).read() if len(sys.argv) == 2 else sys.stdin.read()
        plan = json.loads(text)
    except (OSError, json.JSONDecodeError) as e:
        sys.exit(f"FAIL: the plan cannot be read: {e}")
    found, changes = problems(plan)
    for p in found:
        print(f"FAIL: {p}")
    if found:
        sys.exit(1)
    creates = sum(1 for c in changes if c["change"]["actions"] == ["create"])
    print(f"PASS: the plan is account {PILOT_ACCOUNT}'s alone, tags every taggable resource {TAG[0]}={TAG[1]}, names them {NAME_PREFIX}-*, deletes nothing; {len(changes)} resources, {creates} to create")


if __name__ == "__main__":
    main()
