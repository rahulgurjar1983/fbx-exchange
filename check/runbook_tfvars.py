import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAME = "every_required_variable_is_set_by_the_wrapper_or_listed_in_the_runbook"
MODULES = (
    ("deploy/aws/terraform/pilot", "deploy/aws/pilot-tf.sh", "docs/pilot-runbook.md", "hcl block", "`$HOME/.config/fbx/pilot.tfvars`, outside the repository"),
    ("deploy/pilot-cert/terraform", "deploy/pilot-cert/tf.sh", "specs/001zb-pilot-custody-deploy.md", "paragraph", "**Inputs (build 4, finding 6).**"),
    ("deploy/aws/terraform/production", "deploy/aws/production-tf.sh", "docs/pilot-runbook.md", "json block", "`$HOME/.config/fbx/production.tfvars.json`, mode 0600, outside the repository"),
)
VARIABLE = re.compile(r'^variable\s+"([a-z0-9_]+)"\s*\{', re.M)


def required(module):
    names = []
    for path in sorted((ROOT / module).glob("*.tf")):
        text = path.read_text()
        for m in VARIABLE.finditer(text):
            depth, i = 1, m.end()
            while depth and i < len(text):
                depth += {"{": 1, "}": -1}.get(text[i], 0)
                i += 1
            body = text[m.end():i]
            if not re.search(r"^\s{2}default\s*=", body, re.M):
                names.append(m.group(1))
    return names


def listed(runbook, kind, anchor):
    text = (ROOT / runbook).read_text()
    at = text.find(anchor)
    if at < 0:
        return None
    rest = text[at + len(anchor):]
    if kind == "hcl block":
        block = re.search(r"```hcl\n(.*?)```", rest, re.S)
        return set(re.findall(r"^\s*([a-z0-9_]+)\s*=", block.group(1), re.M)) if block else None
    if kind == "json block":
        block = re.search(r"```json\n(.*?)```", rest, re.S)
        return set(json.loads(block.group(1))) if block else None
    return set(re.findall(r"`([a-z0-9_]+)`", rest.split("\n\n", 1)[0]))


def main():
    problems, said = [], []
    for module, wrapper, runbook, kind, anchor in MODULES:
        text = (ROOT / wrapper).read_text()
        by_wrapper = set(re.findall(r"TF_VAR_([a-z0-9_]+)=", text)) | set(re.findall(r'-var "?([a-z0-9_]+)=', text))
        inputs = listed(runbook, kind, anchor)
        if inputs is None:
            problems.append(f"{runbook} has no {kind} after {anchor!r}")
            continue
        names = required(module)
        if not names:
            problems.append(f"{module} has no variable without a default; the scan read nothing")
        missing = [n for n in names if n not in by_wrapper and n not in inputs]
        if missing:
            problems.append(f"{module}'s {missing} have no default, are not set by {wrapper}, and are not in {runbook}'s {kind} after {anchor!r}")
        said.append(f"{module}: {sorted(set(names) & by_wrapper)} from {wrapper}, {sorted(set(names) - by_wrapper)} in {runbook}")
    if problems:
        print(f"FAIL I.1 {NAME}: {'; '.join(problems)}")
        sys.exit(1)
    print(f"PASS I.1 {NAME}: {'; '.join(said)}")


if __name__ == "__main__":
    main()
