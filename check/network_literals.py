import ast
import io
import pathlib
import re
import sys
import tokenize

ROOT = pathlib.Path(__file__).resolve().parent.parent
RUST_TREES = ("crates/fbx-journal/src", "crates/fbx-server/src", "crates/fbx-api/src")
PYTHON_FILES = ("check/journal_lines.py", "check/snapshot_encoding_4.py", "check/snapshot_encoding_5.py")
NAMES = {"bitcoin", "bitcoin-testnet4", "bitcoin-regtest", "ethereum", "ethereum-sepolia", "ethereum-anvil"}
PREFIXES = {"bitcoin", "ethereum", "bitcoin-", "ethereum-", "tron", "tron-"}
PARTS = {"bc", "tb", "bcrt", "bc1", "tb1", "bcrt1"}
RAIL = re.compile(r"(?:BTC|ETH|USDT|TRX)/[a-z0-9-]+")
TOKENS = re.compile(r"\bhrp\s*::\s*(?:BCRT|BC|TB)\b|\bNetwork\s*::\s*(?:Bitcoin|Testnet4|Testnet|Signet|Regtest)\b|\bis_mainnet\s*\(\s*\)")
SPACE = re.compile(r"\s+")
RUST_ESCAPE = re.compile(r"\\(?:x([0-9a-fA-F]{2})|u\{([0-9a-fA-F_]{1,8})\}|\n\s*|(.))", re.S)
SIMPLE = {"n": "\n", "r": "\r", "t": "\t", "0": "\0", "\\": "\\", "'": "'", '"': '"'}
TEST_MODULE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{")
RAW = re.compile(r'b?r(#*)"')
RUST_ITEM = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+|async\s+|unsafe\s+)*fn\s+(\w+)|^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+(\w+)\s*:")

ALLOWED = {
    ("crates/fbx-journal/src/address.rs", "network_family"): ({"bitcoin": 1, "bitcoin-testnet4": 1, "bitcoin-regtest": 1, "ethereum": 1, "ethereum-sepolia": 1, "ethereum-anvil": 1, "Network::Bitcoin": 1, "Network::Testnet4": 1, "Network::Regtest": 1}, "the predicate (plan 1zs slice 15 part 2b, rule 1)"),
    ("crates/fbx-journal/src/address.rs", "withdrawal_address"): ({"tron": 1}, "row 58: Tron's branch of withdrawal_address stays"),
    ("crates/fbx-journal/src/custody.rs", "MAINNET_RAILS"): ({"BTC/bitcoin": 1, "ETH/ethereum": 1, "USDT/ethereum": 1}, "row d1: rail-id table"),
    ("crates/fbx-journal/src/custody.rs", "REHEARSAL_RAILS"): ({"BTC/bitcoin-testnet4": 1, "ETH/ethereum-sepolia": 1, "USDT/ethereum-sepolia": 1, "BTC/bitcoin-regtest": 1, "ETH/ethereum-anvil": 1, "USDT/ethereum-anvil": 1}, "row d1: rail-id table"),
    ("crates/fbx-journal/src/custody.rs", "FORMAT_2_RAILS"): ({"BTC/bitcoin": 1, "ETH/ethereum": 1, "USDT/ethereum": 1, "BTC/bitcoin-regtest": 1, "BTC/bitcoin-testnet4": 1, "ETH/ethereum-anvil": 1, "ETH/ethereum-sepolia": 1, "TRX/tron-nile": 1, "TRX/tron-tre": 1, "USDT/ethereum-anvil": 1, "USDT/ethereum-sepolia": 1, "USDT/tron-nile": 1, "USDT/tron-tre": 1}, "row d1: rail-id table"),
    ("crates/fbx-journal/src/custody.rs", "is_pilot_rules"): ({"is_mainnet()": 1}, "row s3: is_mainnet() in custody.rs"),
    ("crates/fbx-journal/src/custody.rs", "new"): ({"USDT/ethereum": 1}, "row s4: USDT/ethereum names Tether's constant"),
    ("crates/fbx-journal/src/transaction.rs", "bitcoin_script_address"): ({"bitcoin": 1}, "leftover L1: the mainnet form, which takes no network"),
    ("crates/fbx-server/src/encoding4.rs", "MAINNET_RAILS"): ({"BTC/bitcoin": 1, "ETH/ethereum": 1, "USDT/ethereum": 1}, "row d1: rail-id table"),
    ("crates/fbx-server/src/encoding4.rs", "RAILS"): ({"BTC/bitcoin": 1, "ETH/ethereum": 1, "USDT/ethereum": 1, "BTC/bitcoin-regtest": 1, "BTC/bitcoin-testnet4": 1, "ETH/ethereum-anvil": 1, "ETH/ethereum-sepolia": 1, "TRX/tron-nile": 1, "TRX/tron-tre": 1, "USDT/ethereum-anvil": 1, "USDT/ethereum-sepolia": 1, "USDT/tron-nile": 1, "USDT/tron-tre": 1}, "row d1: rail-id table"),
    ("crates/fbx-server/src/encoding4.rs", "rails"): ({"USDT/ethereum": 1}, "row s4: USDT/ethereum names Tether's constant"),
    ("crates/fbx-server/src/encoding4.rs", "mainnet_attempts_consistent"): ({"USDT/ethereum": 1}, "row s1: spec 1m's ungassed resolution"),
    ("crates/fbx-server/src/ledgers.rs", "fee_coin"): ({"tron": 1}, "row 55: Tron's fee coin by its prefix"),
    ("crates/fbx-server/src/ledgers.rs", "resolvable"): ({"USDT/ethereum": 1}, "row s1: spec 1m's ungassed resolution"),
    ("crates/fbx-api/src/launch_terms.rs", "read"): ({"is_mainnet()": 1}, "row s3: is_mainnet() meaning mainnet"),
    ("crates/fbx-api/src/http.rs", "finality"): ({"bitcoin": 1, "bitcoin-": 1, "ethereum": 1, "ethereum-": 1}, "row s5: a display answer for the page"),
    ("check/journal_lines.py", "RAIL_IDS"): ({"BTC/bitcoin-regtest": 1, "BTC/bitcoin-testnet4": 1, "ETH/ethereum-anvil": 1, "ETH/ethereum-sepolia": 1, "TRX/tron-nile": 1, "TRX/tron-tre": 1, "USDT/ethereum-anvil": 1, "USDT/ethereum-sepolia": 1, "USDT/tron-nile": 1, "USDT/tron-tre": 1}, "row d1: rail-id table"),
    ("check/journal_lines.py", "MAINNET_RAILS"): ({"BTC/bitcoin": 1, "ETH/ethereum": 1, "USDT/ethereum": 1}, "row d1: rail-id table"),
    ("check/journal_lines.py", "mainnet_rails_check"): ({"USDT/ethereum": 1}, "row s4: USDT/ethereum names Tether's constant"),
    ("check/journal_lines.py", "on_attempt_resolved"): ({"USDT/ethereum": 1}, "row s1: spec 1m's ungassed resolution"),
    ("check/journal_lines.py", "REHEARSAL_SETS"): ({"BTC/bitcoin-testnet4": 1, "ETH/ethereum-sepolia": 1, "USDT/ethereum-sepolia": 1, "BTC/bitcoin-regtest": 1, "ETH/ethereum-anvil": 1, "USDT/ethereum-anvil": 1}, "row d1: rail-id table"),
    ("check/snapshot_encoding_4.py", "RAILS"): ({"BTC/bitcoin-regtest": 1, "BTC/bitcoin-testnet4": 1, "ETH/ethereum-anvil": 1, "ETH/ethereum-sepolia": 1, "TRX/tron-nile": 1, "TRX/tron-tre": 1, "USDT/ethereum-anvil": 1, "USDT/ethereum-sepolia": 1, "USDT/tron-nile": 1, "USDT/tron-tre": 1}, "row d1: rail-id table"),
    ("check/snapshot_encoding_4.py", "MAINNET_RAILS"): ({"BTC/bitcoin": 1, "ETH/ethereum": 1, "USDT/ethereum": 1}, "row d1: rail-id table"),
    ("check/snapshot_encoding_4.py", "REHEARSAL_SETS"): ({"BTC/bitcoin-testnet4": 1, "ETH/ethereum-sepolia": 1, "USDT/ethereum-sepolia": 1, "BTC/bitcoin-regtest": 1, "ETH/ethereum-anvil": 1, "USDT/ethereum-anvil": 1}, "row d1: rail-id table"),
    ("check/snapshot_encoding_4.py", "indices"): ({"ethereum": 1, "ethereum-sepolia": 1, "ethereum-anvil": 1}, "row d1: the network-name table of the indices"),
    ("check/snapshot_encoding_4.py", "sender_nonces"): ({"ethereum": 1, "ethereum-sepolia": 1, "ethereum-anvil": 1}, "row d1: the network-name table of the sender nonces"),
    ("check/snapshot_encoding_4.py", "custody_consistent"): ({"USDT/ethereum": 1}, "row s1: spec 1m's ungassed resolution"),
    ("check/snapshot_encoding_4.py", "rails"): ({"USDT/ethereum": 1}, "row s4: USDT/ethereum names Tether's constant"),
    ("check/snapshot_encoding_5.py", "RAILS"): ({"BTC/bitcoin-regtest": 1, "BTC/bitcoin-testnet4": 1, "ETH/ethereum-anvil": 1, "ETH/ethereum-sepolia": 1, "TRX/tron-nile": 1, "TRX/tron-tre": 1, "USDT/ethereum-anvil": 1, "USDT/ethereum-sepolia": 1, "USDT/tron-nile": 1, "USDT/tron-tre": 1}, "row d1: rail-id table"),
    ("check/snapshot_encoding_5.py", "MAINNET_RAILS"): ({"BTC/bitcoin": 1, "ETH/ethereum": 1, "USDT/ethereum": 1}, "row d1: rail-id table"),
    ("check/snapshot_encoding_5.py", "REHEARSAL_SETS"): ({"BTC/bitcoin-testnet4": 1, "ETH/ethereum-sepolia": 1, "USDT/ethereum-sepolia": 1, "BTC/bitcoin-regtest": 1, "ETH/ethereum-anvil": 1, "USDT/ethereum-anvil": 1}, "row d1: rail-id table"),
    ("check/snapshot_encoding_5.py", "indices"): ({"ethereum": 1, "ethereum-sepolia": 1, "ethereum-anvil": 1}, "row d1: the network-name table of the indices"),
    ("check/snapshot_encoding_5.py", "sender_nonces"): ({"ethereum": 1, "ethereum-sepolia": 1, "ethereum-anvil": 1}, "row d1: the network-name table of the sender nonces"),
    ("check/snapshot_encoding_5.py", "custody_consistent"): ({"USDT/ethereum": 1}, "row s1: spec 1m's ungassed resolution"),
    ("check/snapshot_encoding_5.py", "rails"): ({"USDT/ethereum": 1}, "row s4: USDT/ethereum names Tether's constant"),
}


def rust_unescape(text):
    def one(m):
        if m.group(1):
            return chr(int(m.group(1), 16))
        if m.group(2):
            return chr(int(m.group(2).replace("_", ""), 16))
        if m.group(3) is None:
            return ""
        return SIMPLE.get(m.group(3), "\\" + m.group(3))
    return RUST_ESCAPE.sub(one, text)


def flagged(text):
    return text in NAMES or text in PREFIXES or text in PARTS or RAIL.fullmatch(text) is not None


def rust_strings(text):
    out, found = [], []
    i, n, line = 0, len(text), 1

    def keep(chunk):
        return "".join(c if c == "\n" else " " for c in chunk)

    while i < n:
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
        elif text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
        elif (m := RAW.match(text, i)) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            end = '"' + m.group(1)
            j = text.find(end, m.end())
            j = n if j < 0 else j + len(end)
            found.append((line, text[m.end():j - len(end)]))
        elif text[i] == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            j = min(j + 1, n)
            found.append((line, rust_unescape(text[i + 1:j - 1])))
        elif text[i] == "'" and (m := re.match(r"'(?:\\.[^']*|[^'\\])'", text[i:])):
            j = i + len(m.group(0))
        else:
            out.append(text[i])
            line += text[i] == "\n"
            i += 1
            continue
        chunk = text[i:j]
        out.append(keep(chunk))
        line += chunk.count("\n")
        i = j
    return found, "".join(out)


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


def rust_hits(root, path):
    text = path.read_text()
    strings, blanked = rust_strings(text)
    code = blanked.splitlines()
    skipped = set()
    n = 1
    while n <= len(code):
        if code[n - 1].strip() == "#[cfg(test)]":
            end = test_module_end(code, n)
            skipped.update(range(n, end + 1))
            n = end + 1
        else:
            n += 1
    items = {}
    current = None
    for number, line in enumerate(code, 1):
        if (m := RUST_ITEM.match(line)):
            current = m.group(1) or m.group(2)
        items[number] = current
    hits = [(number, literal) for number, literal in strings if flagged(literal)]
    for number, line in enumerate(code, 1):
        hits.extend((number, SPACE.sub("", m.group(0))) for m in TOKENS.finditer(line))
    rel = str(path.relative_to(root))
    return [(rel, items.get(number), number, literal) for number, literal in hits if number not in skipped]


def python_hits(root, path):
    text = path.read_text()
    tree = ast.parse(text)
    items = {}
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            for number in range(node.lineno, node.end_lineno + 1):
                items.setdefault(number, []).append((node.lineno, node.name))
        elif isinstance(node, (ast.Assign, ast.AnnAssign)) and node in tree.body:
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            names = [t.id for t in targets if isinstance(t, ast.Name)]
            for number in range(node.lineno, node.end_lineno + 1):
                items.setdefault(number, []).append((0, names[0] if names else None))
    def item(number):
        return max(items.get(number, [(0, None)]))[1]
    hits = []
    for token in tokenize.generate_tokens(io.StringIO(text).readline):
        if token.type == tokenize.STRING:
            try:
                value = ast.literal_eval(token.string)
            except (ValueError, SyntaxError):
                continue
            if isinstance(value, str) and flagged(value):
                hits.append((token.start[0], value))
        elif token.type == getattr(tokenize, "FSTRING_MIDDLE", None):
            value = token.string.encode("latin-1", "backslashreplace").decode("unicode_escape")
            if flagged(value):
                hits.append((token.start[0], value))
    rel = str(path.relative_to(root))
    return [(rel, item(number), number, literal) for number, literal in hits]


def scan(root):
    hits = []
    for tree in RUST_TREES:
        for path in sorted((root / tree).rglob("*.rs")):
            parts = path.relative_to(root / tree).parts
            if "tests" in parts[:-1] or path.name == "tests.rs":
                continue
            hits.extend(rust_hits(root, path))
    for name in PYTHON_FILES:
        hits.extend(python_hits(root, root / name))
    return hits


def main():
    root = pathlib.Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT
    missing = [p for p in RUST_TREES + PYTHON_FILES if not (root / p).exists()]
    if missing:
        print(f"FAIL: {root} has no {', '.join(missing)}", file=sys.stderr)
        sys.exit(1)
    hits = scan(root)
    failures = []
    counts = {}
    for path, item, number, literal in hits:
        allowed = ALLOWED.get((path, item))
        if allowed and literal in allowed[0]:
            counts[(path, item, literal)] = counts.get((path, item, literal), 0) + 1
        else:
            failures.append(f"{path}:{number}: {literal!r} in {item or 'the module'} is a network literal outside the predicate and the listed tables")
    for (path, item), (literals, row) in ALLOWED.items():
        for literal, listed in sorted(literals.items()):
            found = counts.get((path, item, literal), 0)
            if found != listed:
                failures.append(f"{path}: {literal!r} occurs {found} times in {item}, not the listed {listed} (the allowlist entry for {row})")
    for line in failures:
        print(line)
    if failures:
        print(f"FAIL: {len(failures)} network literals outside the predicate or stale allowlist entries (plan 1zs slice 15 part 2b)")
        sys.exit(1)
    print(f"PASS: every network name in the journal's readers is in the predicate or a listed table ({len(hits)} literals, {len(ALLOWED)} allowlist entries)")


main()
