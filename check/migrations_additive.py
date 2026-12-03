import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIRS = ["crates/fbx-api/migrations", "crates/fbx-io/migrations"]
GRANDFATHERED = {
    "crates/fbx-api/migrations": [f"V{n}" for n in range(1, 10)],
    "crates/fbx-io/migrations": [f"V{n}" for n in range(1, 21)],
}
ALLOW = re.compile(r"^[ \t]*--[ \t]*additive:[ \t]*\S.*$", re.M)
NAME = r'(?:"[^"]+"|[A-Za-z_][A-Za-z0-9_$]*)(?:\.(?:"[^"]+"|[A-Za-z_][A-Za-z0-9_$]*))?'
FUNCTION = re.compile(rf"^CREATE\s+(OR\s+REPLACE\s+)?FUNCTION\s+({NAME})\s*\(([^)]*)\)", re.I | re.S)
ALTER_ADD = re.compile(rf"^ALTER\s+TABLE\s+(?:ONLY\s+)?(?:IF\s+EXISTS\s+)?{NAME}\s+(.*)$", re.I | re.S)
ADD_COLUMN = re.compile(r"^ADD\s+COLUMN\s+(?:IF\s+NOT\s+EXISTS\s+)?\S+\s+(.*)$", re.I | re.S)
SIMPLE = [
    re.compile(r"^CREATE\s+TABLE\s", re.I),
    re.compile(r"^CREATE\s+(UNIQUE\s+)?INDEX\s", re.I),
    re.compile(r"^COMMENT\s+ON\s", re.I),
    re.compile(r"^GRANT\s", re.I),
]


def statements(sql):
    out, cur, i, n = [], [], 0, len(sql)
    while i < n:
        if sql.startswith("--", i):
            j = sql.find("\n", i)
            i = n if j < 0 else j + 1
            continue
        if sql[i] == "'":
            j = i + 1
            while j < n and not (sql[j] == "'" and not sql.startswith("''", j)):
                j += 2 if sql.startswith("''", j) else 1
            cur.append(sql[i:j + 1])
            i = j + 1
            continue
        m = re.match(r"\$[A-Za-z_]*\$", sql[i:])
        if m:
            tag = m.group(0)
            j = sql.find(tag, i + len(tag))
            j = n if j < 0 else j + len(tag)
            cur.append(sql[i:j])
            i = j
            continue
        if sql[i] == ";":
            out.append("".join(cur).strip())
            cur = []
        else:
            cur.append(sql[i])
        i += 1
    out.append("".join(cur).strip())
    return [" ".join(s.split()) for s in out if s.strip()]


def top_level_commas(text):
    parts, depth, cur = [], 0, []
    for ch in text:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        if ch == "," and depth == 0:
            parts.append("".join(cur).strip())
            cur = []
        else:
            cur.append(ch)
    parts.append("".join(cur).strip())
    return parts


def signature(args):
    return " ".join(args.lower().split())


def functions(sql):
    found = {}
    for s in statements(sql):
        m = FUNCTION.match(s)
        if m:
            found.setdefault(m.group(2).lower(), set()).add(signature(m.group(3)))
    return found


def problems_of(sql, earlier):
    found = []
    for s in statements(sql):
        head = s[:80]
        if any(p.match(s) for p in SIMPLE):
            continue
        m = FUNCTION.match(s)
        if m:
            name, sig = m.group(2).lower(), signature(m.group(3))
            known = earlier.get(name)
            if known and sig not in known:
                found.append(f"{head}: replaces {name} with another argument list ({sig}; earlier {sorted(known)})")
            elif known and not m.group(1):
                found.append(f"{head}: CREATE FUNCTION of a name an earlier migration defines")
            continue
        m = ALTER_ADD.match(s)
        if m:
            bad = []
            for clause in top_level_commas(m.group(1)):
                c = ADD_COLUMN.match(clause)
                if not c:
                    bad.append(clause[:60])
                elif re.search(r"\bNOT\s+NULL\b", c.group(1), re.I) and not re.search(r"\bDEFAULT\b", c.group(1), re.I):
                    bad.append(f"{clause[:60]} (NOT NULL without DEFAULT)")
            if bad:
                found.append(f"{head}: only ADD COLUMN, nullable or with a DEFAULT: {bad}")
            continue
        found.append(f"{head}: not an additive statement")
    return found


def version(path):
    return int(path.name[1:].split("__", 1)[0])


def check(root):
    fails, checked = [], 0
    for d in DIRS:
        files = sorted((root / d).glob("V*__*.sql"), key=version)
        names = {f"V{version(f)}" for f in files}
        for old in GRANDFATHERED[d]:
            if old not in names:
                fails.append(f"{d}: grandfathered {old} is not there; the list names only migrations that exist")
        earlier = {}
        for f in files:
            sql = f.read_text(encoding="utf-8")
            if f"V{version(f)}" not in GRANDFATHERED[d]:
                checked += 1
                if not ALLOW.search(sql):
                    fails += [f"{d}/{f.name}: {p}" for p in problems_of(sql, earlier)]
            for name, sigs in functions(sql).items():
                earlier.setdefault(name, set()).update(sigs)
    return fails, checked


def main():
    fails, checked = check(ROOT)
    for f in fails:
        print(f"FAIL: {f}")
    if fails:
        return 1
    grand = sum(len(v) for v in GRANDFATHERED.values())
    print(f"PASS M1 migrations_are_additive_for_one_release: {checked} new migration(s) hold only additive statements or carry an '-- additive:' reason; {grand} grandfathered (plan 1zn)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
