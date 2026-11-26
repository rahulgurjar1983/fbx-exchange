import copy
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "iam_param_reads.py"
MODULE = ROOT / "deploy" / "pilot-cert" / "terraform"
PIN = ROOT / "check" / "fixtures" / "aws_managed_policies" / "AmazonSSMManagedInstanceCore.json"
NAME = "cert_role_reads_only_its_own_parameter_with_the_managed_policy"
CONTAINED = "param_reads_are_contained_by_pattern"
PARAM = "arn:aws:ssm:us-east-1:688090942172:parameter"
LIVE_ROLE = "live_role_is_the_module_role"
UNKNOWN_SET = "an_unknown_policy_set_is_never_empty"
UNSET_SET = "a_computed_policy_set_is_judged_by_the_policies_bound_to_the_role"
SCOPE = "an_offline_pass_on_a_computed_policy_set_names_its_scope"
ROLE = "fbx-pilot-cert-custody"
RECORDED = ROOT / "check" / "fixtures" / "iam_live_role" / ROLE
OWN = "arn:aws:ssm:us-east-1:688090942172:parameter/fbx-pilot/cert/testnet4-wallet-passphrase"
FAKE_AWS = r"""#!/usr/bin/env bash
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "${FAKE_ACCOUNT:-688090942172}" ;;
  "iam get-policy --policy-arn arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore --query Policy.DefaultVersionId --output text") echo "$FAKE_VERSION" ;;
  "iam get-policy-version --policy-arn arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore --version-id "*" --query PolicyVersion.Document --output json") cat "$FAKE_DOCUMENT" ;;
  "iam get-policy --policy-arn arn:aws:iam::aws:policy/"*" --query Policy.DefaultVersionId --output text") name="${4##*/}"; cat "$FAKE_PINS/$name.version" ;;
  "iam get-policy-version --policy-arn arn:aws:iam::aws:policy/"*" --version-id "*" --query PolicyVersion.Document --output json") name="${4##*/}"; cat "$FAKE_PINS/$name.document" ;;
  "iam get-role --role-name "*" --output json") [ "$4" = "$FAKE_ROLE" ] || { echo "An error occurred (NoSuchEntity) when calling the GetRole operation" >&2; exit 254; }; cat "$FAKE_LIVE/get-role.json" ;;
  "iam list-attached-role-policies --role-name $FAKE_ROLE --output json") cat "$FAKE_LIVE/list-attached-role-policies.json" ;;
  "iam list-role-policies --role-name $FAKE_ROLE --output json") cat "$FAKE_LIVE/list-role-policies.json" ;;
  "iam get-role-policy --role-name $FAKE_ROLE --policy-name "*" --output json") cat "$FAKE_LIVE/get-role-policy-$6.json" ;;
  *) echo "fake aws: unexpected $*" >&2; exit 2 ;;
esac
"""


def resource(state, address):
    return next(r for r in state["resources"] if r["address"] == address)


def policy(state):
    return json.loads(resource(state, "aws_iam_role_policy.cert_custody")["values"]["policy"])


def with_policy(state, edit):
    changed = copy.deepcopy(state)
    doc = policy(changed)
    edit(doc)
    resource(changed, "aws_iam_role_policy.cert_custody")["values"]["policy"] = json.dumps(doc)
    return changed


def deny(doc):
    return next(s for s in doc["Statement"] if s.get("Effect") == "Deny")


def main():
    if not CHECK.is_file():
        sys.exit(f"FAIL T.4b {NAME}: {CHECK.relative_to(ROOT)} is missing")
    if not PIN.is_file():
        sys.exit(f"FAIL T.4b {NAME}: {PIN.relative_to(ROOT)} is missing")
    sys.path.insert(0, str(ROOT / "check"))
    import iam_param_reads as m

    problems = []
    pin = json.loads(PIN.read_text())
    if pin.get("version_id") != "v2" or pin.get("arn") != "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore":
        problems.append(f"the pin is {pin.get('arn')} {pin.get('version_id')}, not AmazonSSMManagedInstanceCore v2 (spike 27)")
    states = m.module_states(MODULE)
    if not states:
        sys.exit(f"FAIL T.4b {NAME}: terraform test gave no state for {MODULE.relative_to(ROOT)}")
    state = states[0]
    passed, failed = m.judge_state(state)
    if failed or not any(line.startswith(f"{ROLE}:") for line in passed):
        problems.append(f"the module's own state gives passes {passed} and failures {failed}, not a pass for {ROLE}")

    def refused(what, changed, says):
        _, got = m.judge_state(changed)
        if not any(says in g for g in got):
            problems.append(f"{what} gave {got}, not a failure saying {says!r}")

    refused("no deny (rollout c1-20261126's role)", with_policy(state, lambda d: d.update(Statement=[s for s in d["Statement"] if s.get("Effect") != "Deny"])),
            "ssm:GetParameter on arn:aws:ssm:us-east-1:688090942172:parameter/fbx-pilot/hot/testnet4-wallet-passphrase is allowed")
    refused("a deny that spares the whole cert path", with_policy(state, lambda d: deny(d).update(NotResource=["arn:aws:ssm:us-east-1:688090942172:parameter/fbx-pilot/cert/*"])),
            "parameter/fbx-pilot/cert/other is allowed")
    refused("a deny that also covers its own passphrase", with_policy(state, lambda d: deny(d).update(NotResource=["arn:aws:ssm:us-east-1:688090942172:parameter/none"])),
            f"ssm:GetParameter on {OWN} is explicitDeny, not allowed")
    refused("a deny without GetParameters", with_policy(state, lambda d: deny(d).update(Action=[a for a in deny(d)["Action"] if a != "ssm:GetParameters"])),
            "ssm:GetParameters on arn:aws:ssm:us-east-1:688090942172:parameter/fbx-pilot/hot/testnet4-wallet-passphrase is allowed")
    refused("an allow of ssm:Get* behind a Condition", with_policy(state, lambda d: d["Statement"].append(
        {"Effect": "Allow", "Action": "ssm:Get*", "Resource": "*", "Condition": {"StringEquals": {"aws:RequestedRegion": "us-east-1"}}})), "cannot judge")
    refused("an allow of ssm:GetParametersByPath that the deny spares", with_policy(state, lambda d: d["Statement"].append(
        {"Effect": "Allow", "Action": "ssm:GetParametersByPath", "Resource": "arn:aws:ssm:*:*:parameter/fbx-pilot/cert/*"})), f"ssm:GetParametersByPath on {OWN} is allowed")
    refused("a resource with a policy variable", with_policy(state, lambda d: d["Statement"].append(
        {"Effect": "Allow", "Action": "ssm:GetParameter", "Resource": "arn:aws:ssm:us-east-1:688090942172:parameter/${aws:username}"})), "cannot judge")
    unpinned = copy.deepcopy(state)
    resource(unpinned, "aws_iam_role_policy_attachment.session_manager")["values"]["policy_arn"] = "arn:aws:iam::aws:policy/AmazonSSMFullAccess"
    refused("an attached managed policy with no pinned copy", unpinned, "no pinned copy")
    inline = copy.deepcopy(state)
    resource(inline, "aws_iam_role.cert_custody")["values"]["inline_policy"] = [
        {"name": "x", "policy": json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Action": "ssm:GetParameterHistory", "Resource": "*"}]})}]
    refused("an inline_policy block on the role", inline, "ssm:GetParameterHistory on")
    arns = copy.deepcopy(state)
    resource(arns, "aws_iam_role.cert_custody")["values"]["managed_policy_arns"] = ["arn:aws:iam::688090942172:policy/elsewhere"]
    refused("a managed_policy_arns entry this state does not hold", arns, "no pinned copy")
    foreign = copy.deepcopy(state)
    foreign["resources"].append({"address": "aws_iam_role_policies_exclusive.x", "type": "aws_iam_role_policies_exclusive", "mode": "managed",
                                 "values": {"role_name": ROLE, "policy_names": []}})
    refused("an IAM kind the check does not know", foreign, "cannot judge aws_iam_role_policies_exclusive")
    customer = copy.deepcopy(state)
    customer["resources"].append({"address": "aws_iam_policy.extra", "type": "aws_iam_policy", "mode": "managed",
                                  "values": {"arn": "arn:aws:iam::688090942172:policy/extra", "policy": json.dumps(
                                      {"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "NotAction": "ec2:*", "Resource": "*"}]})}})
    customer["resources"].append({"address": "aws_iam_role_policy_attachment.extra", "type": "aws_iam_role_policy_attachment", "mode": "managed",
                                  "values": {"role": ROLE, "policy_arn": "arn:aws:iam::688090942172:policy/extra"}})
    refused("a customer policy with NotAction attached", customer, "NotAction")
    nodeny = with_policy(customer, lambda d: d.update(Statement=[s for s in d["Statement"] if s.get("Effect") != "Deny"]))
    refused("that customer policy without the deny", nodeny, "NotAction")
    by_name = copy.deepcopy(state)
    resource(by_name, "aws_iam_role_policy.cert_custody")["values"]["role"] = ROLE
    if m.judge_state(by_name)[1]:
        problems.append(f"the inline policy bound by the role's name, not its id, was not found: {m.judge_state(by_name)[1]}")
    stray = copy.deepcopy(state)
    resource(stray, "aws_iam_role_policy.cert_custody")["values"]["role"] = "someone-else"
    refused("its policy bound to a role this state does not hold", stray, "binds no role in this state")

    def other_role(*statements):
        changed = copy.deepcopy(state)
        changed["resources"].append({"address": "aws_iam_role.other", "type": "aws_iam_role", "mode": "managed",
                                     "values": {"name": "fbx-check-other", "id": "fbx-check-other", "arn": "arn:aws:iam::688090942172:role/fbx-check-other"}})
        changed["resources"].append({"address": "aws_iam_role_policy.other", "type": "aws_iam_role_policy", "mode": "managed",
                                     "values": {"role": "fbx-check-other", "name": "other", "policy": json.dumps({"Version": "2012-10-17", "Statement": list(statements)})}})
        return changed

    def contained(what, changed, says):
        _, got = m.judge_state(changed)
        if not any(says in g for g in got):
            problems.append(f"{CONTAINED}: {what} gave {got}, not a failure saying {says!r}")

    contained("an inline Allow of ssm:GetParameter on parameter/secret", other_role({"Effect": "Allow", "Action": "ssm:GetParameter", "Resource": f"{PARAM}/secret"}),
              f"ssm:GetParameter on {PARAM}/secret is allowed")
    contained("a deny with a narrow exception", with_policy(state, lambda d: deny(d).update(NotResource=[OWN, f"{PARAM}/secret"])),
              f"on {PARAM}/secret is allowed")
    contained("an Allow of ssm:* on a path", other_role({"Effect": "Allow", "Action": "ssm:*", "Resource": f"{PARAM}/app/*"}), f"on {PARAM}/app/")
    contained("an Allow of ssm:GetParameters on * behind denies of the old probes' paths", other_role(
        {"Effect": "Allow", "Action": "ssm:GetParameters", "Resource": "*"},
        {"Effect": "Deny", "Action": "ssm:*", "Resource": ["arn:aws:ssm:*:*:parameter/fbx-pilot/*", "arn:aws:ssm:*:*:parameter/fbx-pilot", f"{PARAM}/other"]}),
        "ssm:GetParameters on")
    contained("an Allow with NotResource", with_policy(state, lambda d: d["Statement"].append(
        {"Effect": "Allow", "Action": "ssm:GetParameter", "NotResource": f"{PARAM}/fbx-pilot/hot/*"})), "NotResource")
    contained("an Allow with NotAction", other_role({"Effect": "Allow", "NotAction": "s3:*", "Resource": f"{PARAM}/app"}), "NotAction")
    contained("a deny it cannot prove covers the Allow", other_role(
        {"Effect": "Allow", "Action": "ssm:GetParameter", "Resource": f"{PARAM}/a*b"},
        {"Effect": "Deny", "Action": "ssm:GetParameter", "Resource": f"{PARAM}/*b"}), "cannot prove")
    contained("a deny behind a Condition", other_role(
        {"Effect": "Allow", "Action": "ssm:GetParameter", "Resource": f"{PARAM}/app"},
        {"Effect": "Deny", "Action": "ssm:GetParameter", "Resource": f"{PARAM}/app", "Condition": {"Bool": {"aws:SecureTransport": "false"}}}), f"on {PARAM}/app is allowed")
    unknown_plan = {"resource_changes": [{"address": "aws_iam_role.cert_custody", "type": "aws_iam_role", "mode": "managed", "change": {
        "actions": ["create"], "after": {"name": ROLE}, "after_unknown": {"inline_policy": True, "managed_policy_arns": True, "arn": True, "id": True}}}]}
    planned_state = {"resources": m.planned(unknown_plan)}
    _, got = m.judge_state(planned_state)
    if not any("cannot judge" in g and "known only after apply" in g for g in got):
        problems.append(f"{UNKNOWN_SET}: a planned role with inline_policy and managed_policy_arns unknown gave {got}, not 'cannot judge ... known only after apply'")
    if m.module_sets([planned_state], ROLE):
        problems.append(f"{UNKNOWN_SET}: a planned role with both policy fields unknown was taken for the live comparison as {m.module_sets([planned_state], ROLE)}")
    clean = other_role({"Effect": "Allow", "Action": "ssm:GetParameter", "Resource": f"{PARAM}/app/*"},
                       {"Effect": "Deny", "Action": "ssm:GetParameter*", "Resource": f"{PARAM}/app/*"})
    passed, got = m.judge_state(clean)
    if got or not any(line.startswith("fbx-check-other: reads no parameter") for line in passed):
        problems.append(f"{CONTAINED}: an Allow on a path that a deny of the same path covers gave passes {passed} and failures {got}, not a pass")
    if any("judged only the module's own resources" in line for line in passed):
        problems.append(f"{SCOPE}: a role whose policy fields are set gave a pass naming the computed scope: {passed}")

    def plan_of(role, *changes):
        return {"resource_changes": [{"address": "aws_iam_role.r", "type": "aws_iam_role", "mode": "managed", "change": {
            "actions": ["create"], "after": {"name": role}, "after_unknown": {"inline_policy": True, "managed_policy_arns": True, "arn": True, "id": True}}},
            *({"address": a, "type": t, "mode": "managed", "change": {"actions": ["create"], "after": after, "after_unknown": {"id": True}}} for a, t, after in changes)]}

    both = ("inline_policy", "managed_policy_arns")
    grant = json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Action": "ssm:GetParameter", "Resource": f"{PARAM}/*"}]})
    for what, change in (("a bound aws_iam_role_policy allowing ssm:GetParameter", ("aws_iam_role_policy.r", "aws_iam_role_policy", {"role": "fbx-check-other", "name": "r", "policy": grant})),
                         ("a bound aws_iam_role_policy_attachment of AmazonSSMManagedInstanceCore", ("aws_iam_role_policy_attachment.r", "aws_iam_role_policy_attachment",
                                                                                                    {"role": "fbx-check-other", "policy_arn": pin["arn"]}))):
        passed, got = m.judge_state({"resources": m.planned(plan_of("fbx-check-other", change), both)})
        if passed or not any(g.startswith("fbx-check-other (") and "ssm:GetParameter on" in g and "is allowed" in g for g in got):
            problems.append(f"{UNSET_SET}: a planned role with both policy fields computed and {what}, no deny, gave passes {passed} and failures {got}, not a failure naming fbx-check-other")
    own_policies = (("aws_iam_role_policy.cert_custody", "aws_iam_role_policy", {"role": ROLE, "name": "cert-custody", "policy": json.dumps(policy(state))}),
                    ("aws_iam_role_policy_attachment.session_manager", "aws_iam_role_policy_attachment", {"role": ROLE, "policy_arn": pin["arn"]}))
    passed, got = m.judge_state({"resources": m.planned(plan_of(ROLE, *own_policies), both)})
    line = next((p for p in passed if p.startswith(f"{ROLE}: reads {OWN} alone")), None)
    if got or line is None:
        problems.append(f"{UNSET_SET}: a planned role with both policy fields computed and only the module's deny-covered policies gave passes {passed} and failures {got}, not a pass")
    elif "judged only the module's own resources" not in line or f"--live-role {ROLE} judges the deployed role" not in line:
        problems.append(f"{SCOPE}: the pass on a computed policy set reads {line!r}, without saying it judged only the module's own resources and that --live-role {ROLE} judges the deployed role")
    for named in both:
        passed, got = m.judge_state({"resources": m.planned(plan_of(ROLE, *own_policies), tuple(k for k in both if k != named))})
        if passed or not any(g.startswith(f"{ROLE}: cannot judge") and f"{named} is known only after apply" in g for g in got):
            problems.append(f"{UNSET_SET}: a planned role whose {named}, named by the module's source, is unknown gave passes {passed} and failures {got}, not 'cannot judge: ... {named} is known only after apply'")
    if not callable(getattr(m, "unset_fields", None)):
        problems.append(f"{UNSET_SET}: {CHECK.relative_to(ROOT)} has no unset_fields(module), the source scan module_states uses")
    else:
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp)
            (source / "main.tf").write_text('resource "aws_iam_role" "r" {\n  name                = "fbx-check-other"\n  managed_policy_arns = []\n}\n')
            got = m.unset_fields(source)
            if got != ("inline_policy",):
                problems.append(f"{UNSET_SET}: the source scan of a module naming managed_policy_arns only gave {got}, not ('inline_policy',)")
            values = m.planned(plan_of(ROLE), got)[0]["values"]
            if values.get("managed_policy_arns") != m.UNKNOWN or values.get("inline_policy") != m.UNSET:
                problems.append(f"{UNSET_SET}: with that scan a planned role's managed_policy_arns is {values.get('managed_policy_arns')!r} and inline_policy {values.get('inline_policy')!r}, "
                                f"not unknown and computed")
            (source / "main.tf").write_text('resource "aws_iam_role" "r" {\n  name = "fbx-check-other"\n}\n')
            if m.unset_fields(source) != both:
                problems.append(f"{UNSET_SET}: the source scan of a module naming neither field gave {m.unset_fields(source)}, not {both}")
            (source / "role.tf.json").write_text(json.dumps({"resource": {"aws_iam_role": {"j": {"name": "fbx-check-json", "managed_policy_arns": "${var.arns}"}}}}))
            if m.unset_fields(source) != ("inline_policy",):
                problems.append(f"{UNSET_SET}: the source scan of a module naming managed_policy_arns only in role.tf.json gave {m.unset_fields(source)}, not ('inline_policy',)")
            (source / "role.tf.json").unlink()
            (source / "modules" / "role").mkdir(parents=True)
            (source / "modules" / "role" / "main.tf").write_text('resource "aws_iam_role" "c" {\n  name = "fbx-check-child"\n  inline_policy {\n    name = "c"\n  }\n}\n')
            if m.unset_fields(source) != ("managed_policy_arns",):
                problems.append(f"{UNSET_SET}: the source scan of a module naming inline_policy only in a child directory's .tf gave {m.unset_fields(source)}, not ('managed_policy_arns',)")

    with tempfile.TemporaryDirectory() as tmp:
        fake = Path(tmp)
        (fake / "aws").write_text(FAKE_AWS)
        (fake / "aws").chmod(0o755)
        for path in PIN.parent.glob("*.json"):
            other_pin = json.loads(path.read_text())
            (fake / f"{path.stem}.version").write_text(other_pin["version_id"] + "\n")
            (fake / f"{path.stem}.document").write_text(json.dumps(other_pin["document"]))
        same = fake / "same.json"
        same.write_text(json.dumps(pin["document"]))
        other = fake / "other.json"
        doc = copy.deepcopy(pin["document"])
        doc["Statement"][0]["Action"].append("ssm:GetParametersByPath")
        other.write_text(json.dumps(doc))

        def live(version, document, account="688090942172", role=None, answers=None, name=ROLE):
            env = {"PATH": f"{fake}:{os.environ['PATH']}", "HOME": os.environ.get("HOME", "/"), "FAKE_VERSION": version, "FAKE_DOCUMENT": str(document),
                   "FAKE_ACCOUNT": account, "FAKE_PINS": str(fake), "FAKE_ROLE": name, "FAKE_LIVE": str(answers or RECORDED)}
            extra = ["--live-role", role] if role else []
            return subprocess.run([sys.executable, "-I", str(CHECK), "--live", *extra, str(MODULE)], capture_output=True, text=True, timeout=900, env=env, check=False)

        r = live("v2", same)
        if r.returncode != 0 or "PASS T.4b live" not in r.stdout:
            problems.append(f"--live with AWS's default version equal to the pin exited {r.returncode}: {(r.stdout + r.stderr)[-400:]}")
        for what, args, says in (("a newer default version", ("v3", same), "default version v3"), ("the same version id with another document", ("v2", other), "differs"),
                                 ("another account's credentials", ("v2", same, "123456789012"), "not the pilot's")):
            r = live(*args)
            if r.returncode == 0 or says not in r.stdout + r.stderr:
                problems.append(f"--live with {what} exited {r.returncode} without saying {says!r}: {(r.stdout + r.stderr)[-300:]}")

        def answers(edit):
            folder = Path(tempfile.mkdtemp(dir=tmp))
            for f in RECORDED.glob("*.json"):
                (folder / f.name).write_text(f.read_text())
            module_doc = policy(state)
            body = json.loads((folder / f"get-role-policy-{ROLE}.json").read_text())
            body["PolicyDocument"] = module_doc
            (folder / f"get-role-policy-{ROLE}.json").write_text(json.dumps(body))
            edit(folder)
            return folder

        def edit_json(folder, name, change):
            body = json.loads((folder / name).read_text())
            change(body)
            (folder / name).write_text(json.dumps(body))

        if not (RECORDED / "get-role.json").is_file():
            problems.append(f"{LIVE_ROLE}: the recorded answers {RECORDED.relative_to(ROOT)} are missing")
        else:
            r = live("v2", same, role=ROLE)
            said = r.stdout + r.stderr
            if r.returncode == 0 or "differs" not in said or "parameter/fbx-pilot/hot/testnet4-wallet-passphrase is allowed" not in said:
                problems.append(f"{LIVE_ROLE}: the recorded role of rollout c1-20261126 (no deny) gave exit {r.returncode} without saying it differs and reads hot/*: {said[-500:]}")
            r = live("v2", same, role=ROLE, answers=answers(lambda f: None))
            if r.returncode != 0 or f"PASS T.4b live-role {ROLE}" not in r.stdout:
                problems.append(f"{LIVE_ROLE}: the module's own policies, live, gave exit {r.returncode}: {(r.stdout + r.stderr)[-500:]}")
            for what, edit, says in (
                ("a permissions boundary", lambda f: edit_json(f, "get-role.json", lambda b: b["Role"].update(PermissionsBoundary={
                    "PermissionsBoundaryType": "Policy", "PermissionsBoundaryArn": "arn:aws:iam::688090942172:policy/boundary"})), "permissions boundary"),
                ("an extra attached policy", lambda f: edit_json(f, "list-attached-role-policies.json", lambda b: b["AttachedPolicies"].append(
                    {"PolicyName": "AmazonEC2ContainerRegistryReadOnly", "PolicyArn": "arn:aws:iam::aws:policy/AmazonEC2ContainerRegistryReadOnly"})), "differs"),
                ("an extra inline policy", lambda f: (edit_json(f, "list-role-policies.json", lambda b: b["PolicyNames"].append("extra")),
                                                      (f / "get-role-policy-extra.json").write_text(json.dumps({"RoleName": ROLE, "PolicyName": "extra", "PolicyDocument": {
                                                          "Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Action": "s3:GetObject", "Resource": "*"}]}}))), "differs"),
                ("no attached policy", lambda f: edit_json(f, "list-attached-role-policies.json", lambda b: b.update(AttachedPolicies=[])), "differs"),
            ):
                r = live("v2", same, role=ROLE, answers=answers(edit))
                if r.returncode == 0 or says not in r.stdout + r.stderr:
                    problems.append(f"{LIVE_ROLE}: {what} gave exit {r.returncode} without saying {says!r}: {(r.stdout + r.stderr)[-300:]}")
            r = live("v2", same, role="fbx-nobody", answers=answers(lambda f: None), name="fbx-nobody")
            if r.returncode == 0 or "fbx-nobody" not in r.stdout + r.stderr:
                problems.append(f"{LIVE_ROLE}: a role the module does not hold gave exit {r.returncode}: {(r.stdout + r.stderr)[-300:]}")
            r = live("v2", same, account="123456789012", role=ROLE, answers=answers(lambda f: None))
            if r.returncode == 0 or "not the pilot's" not in r.stdout + r.stderr:
                problems.append(f"{LIVE_ROLE}: another account's credentials gave exit {r.returncode}: {(r.stdout + r.stderr)[-300:]}")

    if problems:
        print(f"FAIL T.4b {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS T.4b {NAME}: the module's terraform test state, with every policy bound to each role and the pinned AmazonSSMManagedInstanceCore v2, lets "
          f"{ROLE} read its passphrase alone; refused: no deny, a deny sparing the cert path or covering its own, a deny without GetParameters, a Condition, "
          f"a path grant, a policy variable, an unpinned managed policy, an inline_policy block, a foreign managed_policy_arns entry, an unknown IAM kind, "
          f"a NotAction customer policy, a policy bound to a role the state lacks; --live fails on a newer default version, another document or another account")
    print(f"PASS T.4b {LIVE_ROLE}: --live-role on the recorded IAM answers of {ROLE} (2026-11-26) fails: the rollout's role differs from the module and reads hot/*; "
          f"the module's own set passes; a permissions boundary, an extra attached or inline policy, no attached policy, a role the module lacks and another account each fail")
    print(f"PASS T.4b {UNKNOWN_SET}: a planned role whose inline_policy and managed_policy_arns are known only after apply cannot be judged offline and is left out of --live-role's comparison")
    print(f"PASS T.4b {UNSET_SET}: a planned role whose policy fields the module's source never names fails, named, with a bound inline policy or an attached "
          f"AmazonSSMManagedInstanceCore and no deny, and passes with only the module's deny-covered policies; a field the source names and the plan leaves unknown "
          f"cannot be judged; the source scan of a module naming managed_policy_arns alone leaves it unknown, named in a .tf.json file or a child directory's .tf too")
    print(f"PASS T.4b {SCOPE}: that pass says it judged only the module's own resources and that --live-role {ROLE} judges the deployed role; a role with its fields set does not")
    print(f"PASS T.4b {CONTAINED}: no sample ARNs: an Allow on parameter/secret, a deny with a narrow exception, ssm:* on a path, Resource * behind denies of the old probes' paths, "
          f"a deny behind a Condition each fail with a witness ARN; an Allow with NotResource or NotAction, and a deny it cannot prove covers an Allow, fail closed; a path allowed and denied passes")


if __name__ == "__main__":
    main()
