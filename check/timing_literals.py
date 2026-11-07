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
RAW = re.compile(r'b?r(#*)"')


def blank(text):
    out = []
    i, n = 0, len(text)

    def keep_newlines(chunk):
        return "".join(c if c == "\n" else " " for c in chunk)

    while i < n:
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            out.append(keep_newlines(text[i:j]))
            i = j
        elif text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            out.append(keep_newlines(text[i:j]))
            i = j
        elif (m := RAW.match(text, i)) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            end = '"' + m.group(1)
            j = text.find(end, m.end())
            j = n if j < 0 else j + len(end)
            out.append(keep_newlines(text[i:j]))
            i = j
        elif text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            j = min(j + 1, n)
            out.append(keep_newlines(text[i:j]))
            i = j
        elif text[i] == "'" and (m := re.match(r"'(?:\\.[^']*|[^'\\])'", text[i:])):
            out.append(keep_newlines(m.group(0)))
            i += len(m.group(0))
        else:
            out.append(text[i])
            i += 1
    return "".join(out)


def test_module_end(code, attribute):
    first = attribute
    while first < len(code) and code[first].strip().startswith("#["):
        first += 1
    if first >= len(code) or not TEST_MODULE.match(code[first]):
        return attribute
    depth = 0
    for n in range(first, len(code)):
        depth += code[n].count("{") - code[n].count("}")
        if depth <= 0:
            return n + 1
    return len(code)


def scan(root):
    found = []
    for path in sorted((root / "crates").glob("*/src/**/*.rs")):
        if path.relative_to(root / "crates").parts[0] == "fbx-budget":
            continue
        text = path.read_text()
        lines = text.splitlines()
        code = blank(text).splitlines()
        skip_until = 0
        for n, line in enumerate(lines, 1):
            if n <= skip_until:
                continue
            if code[n - 1].strip() == "#[cfg(test)]":
                skip_until = test_module_end(code, n)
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
