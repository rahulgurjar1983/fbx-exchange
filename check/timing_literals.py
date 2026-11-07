import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
DURATION = re.compile(r"Duration::(?:from_[a-z0-9_]+|new)\(\s*[0-9]")
DURATION_STRING = re.compile(r"""["'][0-9][0-9_]*\s*(?:ms|s|min|h)["']""")
MS_DEFAULT = re.compile(r'"FBX_[A-Z_]*_MS"\s*,\s*"[0-9][0-9_]*"')
UNIT_CONST = re.compile(r"\bconst\s+([A-Z0-9_]*(?:_NS|_MICROS|_MILLIS|_SECS|_MS))\s*:[^=]*=\s*[0-9]")
CALENDAR = {
    "DAY_MICROS": "a UTC day, a calendar unit, not a timing",
    "USDT_FAUCET_MICROS": "an amount in micro-USDT, not a time",
}


TEST_MODULE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
NOISE = re.compile(r"//.*$|\"(?:\\.|[^\"\\])*\"|'(?:\\.|[^'\\])'")


def test_module_end(lines, attribute):
    first = attribute
    while first < len(lines) and lines[first].strip().startswith("#["):
        first += 1
    if first >= len(lines) or not TEST_MODULE.match(lines[first]):
        return attribute
    depth = 0
    for n in range(first, len(lines)):
        code = NOISE.sub("", lines[n])
        depth += code.count("{") - code.count("}")
        if depth <= 0:
            return n + 1
    return len(lines)


def scan(root):
    found = []
    for path in sorted((root / "crates").glob("*/src/**/*.rs")):
        if path.relative_to(root / "crates").parts[0] == "fbx-budget":
            continue
        lines = path.read_text().splitlines()
        skip_until = 0
        for n, line in enumerate(lines, 1):
            if n <= skip_until:
                continue
            if line.strip() == "#[cfg(test)]":
                skip_until = test_module_end(lines, n)
                continue
            m = UNIT_CONST.search(line)
            if m and m.group(1) in CALENDAR:
                continue
            if DURATION.search(line) or m or DURATION_STRING.search(line) or MS_DEFAULT.search(line):
                found.append(f"{path.relative_to(root)}:{n}: {line.strip()}")
    return found


def main():
    root = pathlib.Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT
    if not (root / "crates" / "fbx-budget" / "src" / "lib.rs").is_file():
        print(f"FAIL: {root} has no crates/fbx-budget", file=sys.stderr)
        sys.exit(1)
    found = scan(root)
    for line in found:
        print(line)
    if found:
        print(f"FAIL: {len(found)} timing literals outside fbx-budget (fbx-exchange spec 2)")
        sys.exit(1)
    print("PASS: every timing in crates/*/src comes from fbx-budget")


main()
