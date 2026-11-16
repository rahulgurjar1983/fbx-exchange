import copy
import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "pilot_node_plan.py"

GOOD = {
    "configuration": {
        "provider_config": {
            "aws": {
                "name": "aws",
                "full_name": "registry.terraform.io/hashicorp/aws",
                "expressions": {
                    "region": {"constant_value": "us-east-1"},
                    "allowed_account_ids": {"constant_value": ["688090942172"]},
                    "default_tags": [{"tags": {"constant_value": {"fbx-env": "pilot"}}}],
                },
            }
        }
    },
    "resource_changes": [
        {
            "address": "aws_vpc.pilot",
            "mode": "managed",
            "change": {"actions": ["create"], "after": {"tags_all": {"fbx-env": "pilot", "Name": "fbx-pilot"}}, "after_unknown": {}},
        },
        {
            "address": "aws_route_table_association.private",
            "mode": "managed",
            "change": {"actions": ["create"], "after": {"subnet_id": None}, "after_unknown": {"id": True}},
        },
        {
            "address": "data.aws_caller_identity.current",
            "mode": "data",
            "change": {"actions": ["read"], "after": {}, "after_unknown": {}},
        },
    ],
}


def run(plan):
    with tempfile.NamedTemporaryFile("w", suffix=".json") as f:
        json.dump(plan, f)
        f.flush()
        return subprocess.run([sys.executable, "-I", str(CHECK), f.name], capture_output=True, text=True)


def planted(change):
    plan = copy.deepcopy(GOOD)
    change(plan)
    return plan


def main():
    if not CHECK.is_file():
        sys.exit(f"FAIL: {CHECK.relative_to(ROOT)} is missing")
    good = run(GOOD)
    if good.returncode != 0 or "PASS" not in good.stdout or "2 resources, 2 to create" not in good.stdout:
        sys.exit(f"FAIL: the checker refused a plan that is the pilot's and tags everything:\n{good.stdout}{good.stderr}")
    cases = {
        "a resource without fbx-env=pilot": (lambda p: p["resource_changes"][0]["change"]["after"].update(tags_all={"Name": "fbx-pilot"}), "is not tagged fbx-env=pilot"),
        "a tag whose value is unknown at plan": (lambda p: (p["resource_changes"][0]["change"]["after"].pop("tags_all"), p["resource_changes"][0]["change"]["after_unknown"].update(tags_all=True)), "is not tagged fbx-env=pilot"),
        "a resource named outside fbx-pilot-*": (lambda p: p["resource_changes"][0]["change"]["after"]["tags_all"].update(Name="dev-aws"), "not fbx-pilot-*"),
        "a provider that allows another account": (lambda p: p["configuration"]["provider_config"]["aws"]["expressions"]["allowed_account_ids"].update(constant_value=["688090942172", "123456789012"]), "not only 688090942172"),
        "a provider without allowed_account_ids": (lambda p: p["configuration"]["provider_config"]["aws"]["expressions"].pop("allowed_account_ids"), "not only 688090942172"),
        "a provider without the default tag": (lambda p: p["configuration"]["provider_config"]["aws"]["expressions"].update(default_tags=[]), "does not tag fbx-env=pilot"),
        "a second, untagged provider configuration": (lambda p: p["configuration"]["provider_config"].update({"aws.other": {"name": "aws", "alias": "other", "expressions": {"allowed_account_ids": {"constant_value": ["688090942172"]}}}}), "does not tag fbx-env=pilot"),
        "a deletion": (lambda p: p["resource_changes"][1]["change"].update(actions=["delete", "create"]), "would be deleted"),
        "an empty plan": (lambda p: p.update(resource_changes=[]), "changes no resource"),
    }
    for name, (change, expected) in cases.items():
        r = run(planted(change))
        if r.returncode == 0 or expected not in r.stdout:
            sys.exit(f"FAIL: the checker accepted {name}, or refused it for another reason:\n{r.stdout}{r.stderr}")
    print(f"PASS: check/pilot_node_plan.py accepts the pilot's plan and refuses {', '.join(cases)}")


if __name__ == "__main__":
    main()
