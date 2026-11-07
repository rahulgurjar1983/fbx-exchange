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


def scan(root):
    found = []
    for path in sorted((root / "crates").glob("*/src/**/*.rs")):
        if path.relative_to(root / "crates").parts[0] == "fbx-budget":
            continue
        skipping, depth, opened = False, 0, False
        for n, line in enumerate(path.read_text().splitlines(), 1):
            if line.strip() == "#[cfg(test)]":
                skipping, depth, opened = True, 0, False
                continue
            if skipping:
                depth += line.count("{") - line.count("}")
                opened = opened or "{" in line
                if opened and depth <= 0:
                    skipping = False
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
