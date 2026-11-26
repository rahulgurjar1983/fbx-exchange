import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KINDS = ("aws_security_group", "aws_default_security_group", "aws_security_group_rule", "aws_vpc_security_group_ingress_rule",
         "aws_vpc_security_group_egress_rule")
ALLOWED = re.compile(r"[a-zA-Z0-9 ._\-:/()#,@\[\]+=&;{}!$*]*")
LIMIT = 255
RESOURCE = re.compile(r'^\s*resource\s+"([a-z0-9_]+)"\s+"([A-Za-z0-9_-]+)"\s*\{(.*)$')
DECLARED = re.compile(r'resource\s*"?(' + "|".join(KINDS) + r')\b')
BLOCK = re.compile(r"^\s*([a-z_]+)\s*\{\s*$")
INLINE_BLOCK = re.compile(r'^\s*(dynamic\s+"[^"]*"|[a-z_]+)\s*\{\s*\S')
DESCRIPTION = re.compile(r"^\s*description\s*=\s*(.*?)\s*$")
LITERAL = re.compile(r'"((?:[^"\\]|\\.)*)"')


def depth_change(line):
    change, quoted, escaped = 0, False, False
    for c in line:
        if escaped:
            escaped = False
        elif c == "\\":
            escaped = True
        elif c == '"':
            quoted = not quoted
        elif not quoted and c == "{":
            change += 1
        elif not quoted and c == "}":
            change -= 1
    return change


def uncommented(line):
    quoted, escaped = False, False
    for i, c in enumerate(line):
        if escaped:
            escaped = False
        elif c == "\\":
            escaped = True
        elif c == '"':
            quoted = not quoted
        elif not quoted and (c == "#" or line.startswith("//", i)):
            return line[:i].rstrip()
    return line


def judge(value):
    m = LITERAL.fullmatch(value)
    if not m:
        return f"is not one literal string: {value[:80]}"
    text = m.group(1)
    if "${" in text or "%{" in text:
        return f"interpolates: {text[:80]!r}"
    if "\\" in text:
        return f"holds an escape: {text[:80]!r}"
    if len(text) > LIMIT:
        return f"is {len(text)} characters, over EC2's {LIMIT}"
    if not ALLOWED.fullmatch(text):
        bad = sorted({c for c in text if not ALLOWED.fullmatch(c)})
        return f"holds {bad}, outside EC2's set a-zA-Z0-9 ._-:/()#,@[]+=&;{{}}!$* and space: {text!r}"
    return None


def scan(base):
    found, refused = [], []
    for path in sorted(Path(base).rglob("*.tf")):
        if ".terraform" in path.relative_to(base).parts:
            continue
        try:
            shown = path.relative_to(ROOT)
        except ValueError:
            shown = path
        resource, depth, nested, parsed = None, 0, [], 0
        text = path.read_text()
        for line in (uncommented(raw) for raw in text.splitlines()):
            if resource is None:
                m = RESOURCE.match(line)
                if m and m.group(1) in KINDS:
                    parsed += 1
                    if m.group(3).strip():
                        refused.append(f"{shown} {m.group(1)}.{m.group(2)}: a one-line block, which this scan does not read; write it over lines")
                        continue
                    resource, depth, nested = f"{m.group(1)}.{m.group(2)}", 1, []
                continue
            if (inline := INLINE_BLOCK.match(line)):
                refused.append(f"{shown} {resource}: a nested {inline.group(1)} block on one line, which this scan does not read; write it over lines")
            if depth == 1 and not nested and (d := DESCRIPTION.match(line)):
                where = f"{shown} {resource}"
            elif depth >= 2 and (d := DESCRIPTION.match(line)):
                where = f"{shown} {resource} {' '.join(nested)}"
            else:
                d = None
            if d:
                problem = judge(d.group(1))
                (refused if problem else found).append(f"{where}: {problem}" if problem else f"{where}: {d.group(1)}")
            b = BLOCK.match(line)
            change = depth_change(line)
            if b and change == 1:
                nested.append(b.group(1))
            elif change < 0 and nested:
                nested = nested[:change] if len(nested) >= -change else []
            depth += change
            if depth <= 0:
                resource = None
        declared = len(DECLARED.findall(text))
        if declared != parsed:
            refused.append(f"{shown}: {declared} security group or rule declarations, {parsed} read; the scan cannot judge the rest")
    return found, refused


def main():
    found, refused = scan(ROOT / "deploy")
    if refused:
        for r in refused:
            print(f"FAIL T.7: {r}")
        sys.exit(1)
    print(f"PASS T.7: {len(found)} security group and rule descriptions under deploy/ are literals of at most {LIMIT} characters in EC2's set")


if __name__ == "__main__":
    main()
