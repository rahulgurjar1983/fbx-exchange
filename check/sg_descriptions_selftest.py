import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "check" / "sg_descriptions.py"
NAME = "every_security_group_description_is_in_ec2s_set"


def main():
    if not CHECK.is_file():
        sys.exit(f"FAIL T.7 {NAME}: {CHECK.relative_to(ROOT)} is missing")
    sys.path.insert(0, str(ROOT / "check"))
    import sg_descriptions as s

    problems = []
    found, refused = s.scan(ROOT / "deploy")
    if refused:
        problems.append(f"deploy/ has descriptions EC2 refuses: {refused}")
    for where in ("deploy/pilot-cert/terraform/main.tf aws_vpc_security_group_ingress_rule.exchange_custody",
                  "deploy/pilot-cert/terraform/main.tf aws_security_group.cert_custody",
                  "deploy/pilot-cert/terraform/main.tf aws_security_group.cert_custody egress",
                  "deploy/aws/terraform/pilot/main.tf aws_security_group.exchange"):
        if not any(f.startswith(where + ":") for f in found):
            problems.append(f"the scan did not read {where}'s description")

    good = 'resource "aws_security_group" "g" {\n  name = "g"\n  tags = { Name = "g" }\n  description = "fbx: a-z A-Z 0-9 ._-:/()#,@[]+=&;{}!$*"\n  egress {\n    description = "out"\n  }\n}\n'
    planted = {
        "an apostrophe in a rule (rollout c1-20261126 W1)": 'resource "aws_vpc_security_group_ingress_rule" "r" {\n  description = "the exchange\'s custody listener"\n}\n',
        "256 characters on a group": 'resource "aws_security_group" "g" {\n  description = "' + "a" * 256 + '"\n}\n',
        "an interpolation": 'resource "aws_security_group_rule" "r" {\n  description = "to ${var.x}"\n}\n',
        "a non-literal": 'resource "aws_vpc_security_group_egress_rule" "r" {\n  description = local.text\n}\n',
        "a Unicode dash in a nested ingress block": 'resource "aws_security_group" "g" {\n  description = "ok"\n  ingress {\n    description = "a – b"\n  }\n}\n',
        "a heredoc": 'resource "aws_security_group" "g" {\n  description = <<EOT\nx\nEOT\n}\n',
        "a one-line block (review round 1)": 'resource "aws_security_group" "g" { description = "the exchange\'s" }\n',
        "a trailing comment after the brace": 'resource "aws_security_group" "g" { # the exchange group\n  description = "the exchange\'s"\n}\n',
        "a trailing comment after the description": 'resource "aws_security_group" "g" {\n  description = "the exchange\'s" # note\n}\n',
        "an indented declaration": '  resource "aws_security_group_rule" "r" {\n  description = "the exchange\'s"\n}\n',
        "a declaration with unquoted labels": 'resource aws_security_group g {\n  description = "the exchange\'s"\n}\n',
        "a one-line nested ingress block (review round 2)": 'resource "aws_security_group" "g" {\n  description = "ok"\n  ingress { description = "bad?" }\n}\n',
        "a one-line nested block with an allowed description": 'resource "aws_security_group" "g" {\n  description = "ok"\n  egress { description = "out" }\n}\n',
        "a one-line dynamic block": 'resource "aws_security_group" "g" {\n  description = "ok"\n  dynamic "ingress" { for_each = [] }\n}\n',
        "a declaration with no space before its brace": 'resource "aws_vpc_security_group_ingress_rule" "r"{\n  description = "the exchange\'s"\n}\n',
    }
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        (base / "good").mkdir()
        (base / "good" / "main.tf").write_text(good)
        found_good, refused_good = s.scan(base / "good")
        if refused_good or len(found_good) != 2:
            problems.append(f"a group and a nested rule with only EC2's characters gave found {found_good}, refused {refused_good}")
        for what, text in planted.items():
            folder = base / str(abs(hash(what)))
            folder.mkdir()
            (folder / "main.tf").write_text(text)
            _, refused_planted = s.scan(folder)
            if not refused_planted:
                problems.append(f"{what} was not refused")
        (base / "ignored" / ".terraform" / "modules").mkdir(parents=True)
        (base / "ignored" / ".terraform" / "modules" / "x.tf").write_text(planted["an apostrophe in a rule (rollout c1-20261126 W1)"])
        if s.scan(base / "ignored")[1]:
            problems.append("a .tf under .terraform/ (a fetched module, not ours) was judged")

    if problems:
        print(f"FAIL T.7 {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS T.7 {NAME}: every security group, nested rule and rule resource description under deploy/ is a literal of at most 255 characters "
          f"from EC2's set (plan 1zb fact 29); refused when planted: {', '.join(planted)}")


if __name__ == "__main__":
    main()
