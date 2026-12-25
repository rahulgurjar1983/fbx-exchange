import json
import re
import sys
from collections import Counter
from pathlib import Path

USAGE = "usage: pilot-plan-class.py <plan json>; prints a redacted summary, then none, safe or stop <reasons>"
WORD = re.compile(r"^[a-z][a-z0-9_]{0,63}$")
UPDATES_ALLOWED = {
    "aws_cloudwatch_metric_alarm": {"alarm_description"},
}
NEEDS_A_PERSON = (
    (re.compile(r"^aws_iam_"), "an IAM policy, role or user"),
    (re.compile(r"^aws_(vpc_)?security_group"), "a security group or its rules"),
    (re.compile(r"^aws_kms_"), "a KMS key"),
    (re.compile(r"^aws_s3_bucket_policy$"), "a bucket policy"),
    (re.compile(r"^aws_s3_bucket_object_lock_configuration$"), "an Object Lock setting"),
    (re.compile(r"^aws_s3_bucket_versioning$"), "a versioning setting"),
    (re.compile(r"^aws_route53_"), "DNS"),
    (re.compile(r"^aws_instance$"), "the exchange instance or another host"),
)
SKIP = ({"no-op"}, {"read"})


def safe_word(text):
    return text if isinstance(text, str) and WORD.fullmatch(text) else "redacted"


def bare(entry):
    return f"{safe_word(entry.get('type'))}.{safe_word(entry.get('name'))}"


def kind(actions):
    if actions == ["create"]:
        return "create"
    if actions == ["update"]:
        return "update"
    if actions == ["delete"]:
        return "delete"
    if sorted(actions) == ["create", "delete"]:
        return "replace"
    if actions == ["forget"]:
        return "forget"
    if actions == ["no-op"]:
        return "no-op"
    if actions == ["read"]:
        return "read"
    return "unknown-action"


def changed(change):
    before = change.get("before") or {}
    after = change.get("after") or {}
    unknown = change.get("after_unknown") or {}
    if not isinstance(before, dict) or not isinstance(after, dict) or not isinstance(unknown, dict):
        return None
    keys = {k for k in set(before) | set(after) if before.get(k) != after.get(k)}
    return keys | {k for k, v in unknown.items() if v}


def judge(entry):
    name = bare(entry)
    change = entry.get("change") if isinstance(entry.get("change"), dict) else {}
    actions = change.get("actions")
    if not isinstance(actions, list):
        return name, "unknown-action", f"{name} has no actions"
    what = kind(actions)
    if entry.get("module_address"):
        return name, what, f"{name} is in a module, which this classifier does not judge"
    if change.get("importing") is not None:
        return name, "import", f"{name} is an import"
    if entry.get("previous_address"):
        return name, "moved", f"{name} moved from another address"
    if set(actions) in SKIP:
        return name, what, None
    if entry.get("mode") != "managed":
        return name, what, f"{name} {what}: not a managed resource"
    if what in ("delete", "replace", "forget"):
        return name, what, f"{name} {what}: a delete, replace or forget is never applied automatically"
    if what == "unknown-action":
        return name, what, f"{name} has actions this classifier does not know"
    rtype = str(entry.get("type", ""))
    for pattern, reason in NEEDS_A_PERSON:
        if pattern.search(rtype):
            return name, what, f"{name} {what}: {reason} needs a person"
    if what == "create":
        return name, what, f"{name} create: only listed in-place updates apply automatically"
    allowed = UPDATES_ALLOWED.get(rtype)
    if allowed is None:
        return name, what, f"{name} update: the type is not on the allowlist"
    keys = changed(change)
    if keys is None:
        return name, what, f"{name} update: its before and after are not objects"
    extra = sorted(safe_word(k) for k in keys - allowed)
    if extra or not keys:
        return name, what, f"{name} update of {extra or 'nothing it can name'}: not on the allowlist"
    return name, what, None


def classify(plan):
    if not isinstance(plan, dict) or "format_version" not in plan:
        sys.exit("refused: the file is not a terraform show -json plan")
    changes = plan.get("resource_changes", [])
    outputs = plan.get("output_changes", {})
    if not isinstance(changes, list) or not isinstance(outputs, dict):
        sys.exit("refused: the plan's resource_changes or output_changes have the wrong shape")
    reasons = []
    if plan.get("errored"):
        reasons.append("the plan errored")
    if plan.get("complete") is False:
        reasons.append("the plan is not complete")
    counts = Counter()
    for entry in changes:
        if not isinstance(entry, dict):
            sys.exit("refused: a resource change is not an object")
        name, what, reason = judge(entry)
        if what not in ("no-op", "read") or reason:
            counts[(what, name)] += 1
        if reason:
            reasons.append(reason)
    moved_outputs = sum(1 for o in outputs.values() if not isinstance(o, dict) or o.get("actions") != ["no-op"])
    lines = [f"pilot Terraform plan: {sum(counts.values())} resource change(s), {moved_outputs} output change(s)"]
    for action in sorted({a for a, _ in counts}):
        total = sum(n for (a, _), n in counts.items() if a == action)
        lines.append(f"{action}: {total}")
        lines += [f"  {n} {action} {name}" for (a, name), n in sorted(counts.items()) if a == action]
    if reasons:
        verdict = "stop " + "; ".join(reasons)
    elif counts or moved_outputs:
        verdict = "safe"
    else:
        verdict = "none"
    return lines, verdict


def main():
    if len(sys.argv) != 2:
        sys.exit(USAGE)
    try:
        plan = json.loads(Path(sys.argv[1]).read_text())
    except (OSError, json.JSONDecodeError):
        sys.exit("refused: the plan JSON is missing or unreadable")
    lines, verdict = classify(plan)
    print("\n".join(lines + [verdict]))
    sys.exit(3 if verdict.startswith("stop") else 0)


if __name__ == "__main__":
    main()
