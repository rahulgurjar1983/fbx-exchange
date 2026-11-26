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
ROLE = "fbx-pilot-cert-custody"
OWN = "arn:aws:ssm:us-east-1:688090942172:parameter/fbx-pilot/cert/testnet4-wallet-passphrase"
FAKE_AWS = r"""#!/usr/bin/env bash
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "${FAKE_ACCOUNT:-688090942172}" ;;
  "iam get-policy --policy-arn arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore --query Policy.DefaultVersionId --output text") echo "$FAKE_VERSION" ;;
  "iam get-policy-version --policy-arn arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore --version-id "*" --query PolicyVersion.Document --output json") cat "$FAKE_DOCUMENT" ;;
  "iam get-policy --policy-arn arn:aws:iam::aws:policy/"*" --query Policy.DefaultVersionId --output text") name="${4##*/}"; cat "$FAKE_PINS/$name.version" ;;
  "iam get-policy-version --policy-arn arn:aws:iam::aws:policy/"*" --version-id "*" --query PolicyVersion.Document --output json") name="${4##*/}"; cat "$FAKE_PINS/$name.document" ;;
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
    clean = other_role({"Effect": "Allow", "Action": "ssm:GetParameter", "Resource": f"{PARAM}/app/*"},
                       {"Effect": "Deny", "Action": "ssm:GetParameter*", "Resource": f"{PARAM}/app/*"})
    passed, got = m.judge_state(clean)
    if got or not any(line.startswith("fbx-check-other: reads no parameter") for line in passed):
        problems.append(f"{CONTAINED}: an Allow on a path that a deny of the same path covers gave passes {passed} and failures {got}, not a pass")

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

        def live(version, document, account="688090942172"):
            env = {"PATH": f"{fake}:{os.environ['PATH']}", "HOME": os.environ.get("HOME", "/"), "FAKE_VERSION": version, "FAKE_DOCUMENT": str(document),
                   "FAKE_ACCOUNT": account, "FAKE_PINS": str(fake)}
            return subprocess.run([sys.executable, "-I", str(CHECK), "--live", str(MODULE)], capture_output=True, text=True, timeout=600, env=env, check=False)

        r = live("v2", same)
        if r.returncode != 0 or "PASS T.4b live" not in r.stdout:
            problems.append(f"--live with AWS's default version equal to the pin exited {r.returncode}: {(r.stdout + r.stderr)[-400:]}")
        for what, args, says in (("a newer default version", ("v3", same), "default version v3"), ("the same version id with another document", ("v2", other), "differs"),
                                 ("another account's credentials", ("v2", same, "123456789012"), "not the pilot's")):
            r = live(*args)
            if r.returncode == 0 or says not in r.stdout + r.stderr:
                problems.append(f"--live with {what} exited {r.returncode} without saying {says!r}: {(r.stdout + r.stderr)[-300:]}")

    if problems:
        print(f"FAIL T.4b {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS T.4b {NAME}: the module's terraform test state, with every policy bound to each role and the pinned AmazonSSMManagedInstanceCore v2, lets "
          f"{ROLE} read its passphrase alone; refused: no deny, a deny sparing the cert path or covering its own, a deny without GetParameters, a Condition, "
          f"a path grant, a policy variable, an unpinned managed policy, an inline_policy block, a foreign managed_policy_arns entry, an unknown IAM kind, "
          f"a NotAction customer policy, a policy bound to a role the state lacks; --live fails on a newer default version, another document or another account")
    print(f"PASS T.4b {CONTAINED}: no sample ARNs: an Allow on parameter/secret, a deny with a narrow exception, ssm:* on a path, Resource * behind denies of the old probes' paths, "
          f"a deny behind a Condition each fail with a witness ARN; an Allow with NotResource or NotAction, and a deny it cannot prove covers an Allow, fail closed; a path allowed and denied passes")


if __name__ == "__main__":
    main()
