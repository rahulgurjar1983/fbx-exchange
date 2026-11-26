import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MODULE = ROOT / "deploy" / "pilot-cert" / "terraform"
PLAN = ROOT / "specs" / "001zb-pilot-custody-deploy.md"
NAME = "the_plan_names_every_resource_kind_w1_makes"
WORDS = {
    "aws_security_group": ("group", "security group"),
    "aws_vpc_security_group_ingress_rule": ("9443 rule", "exchange rule"),
    "aws_iam_role": ("role", "role"),
    "aws_iam_role_policy": ("role", "ssm:GetParameter"),
    "aws_iam_role_policy_attachment": ("role", "AmazonSSMManagedInstanceCore"),
    "aws_iam_instance_profile": ("profile", None),
    "aws_key_pair": ("key pair", "key pair"),
    "aws_instance": ("instance", "instance"),
    "aws_ebs_volume": ("data volume", "data volume"),
    "aws_volume_attachment": ("attachment", "attached as"),
    "aws_ecr_repository": ("ECR repository", None),
    "aws_cloudwatch_log_group": ("log groups", None),
    "aws_cloudwatch_log_metric_filter": ("filters", None),
    "aws_cloudwatch_metric_alarm": ("alarms", None),
}


def main():
    sys.path.insert(0, str(ROOT / "check"))
    import pilot_cert_plan

    problems = []
    found = set()
    for path in sorted(MODULE.glob("*.tf")):
        found |= {f"{k}.{n}" for k, n in re.findall(r'^resource\s+"([a-z0-9_]+)"\s+"([a-z0-9_]+)"', path.read_text(), re.M)}
    listed = {re.sub(r"\[\d+\]$", "", a) for a in pilot_cert_plan.ADDRESSES}
    if found != listed:
        problems.append(f"pilot_cert_plan.py's list and the module differ: only in the module {sorted(found - listed)}, only in the list {sorted(listed - found)}")
    text = PLAN.read_text()
    section3 = text[text.index("## 3. "):text.index("## 4. ")]
    w1 = next((line for line in text.splitlines() if line.startswith("| W1 | ")), "")
    if not w1:
        problems.append("section 7 has no W1 row")
    for kind in sorted({a.split(".")[0] for a in found}):
        if kind not in WORDS:
            problems.append(f"the module makes {kind}, which this check has no plan word for")
            continue
        word, word3 = WORDS[kind]
        if word.lower() not in w1.lower():
            problems.append(f"section 7's W1 row does not name {kind} ({word!r})")
        if word3 and word3.lower() not in section3.lower():
            problems.append(f"section 3 does not name {kind} ({word3!r})")
    if problems:
        print(f"FAIL P.1 {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS P.1 {NAME}: pilot_cert_plan.py's list equals deploy/pilot-cert/terraform's {len(found)} resources, and section 7's W1 row and section 3 name each kind")


if __name__ == "__main__":
    main()
