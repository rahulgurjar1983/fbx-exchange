import hashlib
import re
import sys
from itertools import groupby
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIRS = ["crates/fbx-api/migrations", "crates/fbx-io/migrations"]
GRANDFATHERED = {
    "crates/fbx-api/migrations": [f"V{n}" for n in range(1, 10)],
    "crates/fbx-io/migrations": [f"V{n}" for n in range(1, 21)],
}
REVIEWED = {
    "crates/fbx-io/migrations": {
        "V21": {
            "sha256": "e6fbd728d5a568c7db5b347fa66cf3fefa1759a9031076d9ba29b85287a7b4bf",
            "statements": ["insert into record_kind", "replace function fbx_append"],
            "reason": "plan 1zr S3 adds three record kinds to record_kind and to fbx_append's rule that keeps format-2 kinds out of a format-1 journal; the previous release writes none of them",
        },
        "V22": {
            "sha256": "42f5b8b5aa0f8e5338f484c3a3fd19ab6500bc665dd8f89bbc4be26f4a8d0564",
            "statements": ["revoke function fbx_append_v21", "replace function fbx_append"],
            "reason": "plan 1zy S1 keeps the append signature, grants and record and error contract, and makes its V21 fallback private",
        },
        "V24": {
            "sha256": "7027dd6bb68f8774210d94a0c1f67ae0911318a43a230b08279f54cbbec5cdc4",
            "statements": ["insert into definition_attempt", "revoke table definition_attempt"],
            "reason": "plan 1zz slice 04 seeds and makes private public.definition_attempt, a table this same migration creates, so the previous release never reads or writes it",
        },
    },
}
MARKER = re.compile(r"^--[ \t]*(additive|contract):[ \t]*(\S.*)$")
NAME = r'(?:"[^"]+"|[A-Za-z_][A-Za-z0-9_$]*)(?:\.(?:"[^"]+"|[A-Za-z_][A-Za-z0-9_$]*))?'
FUNCTION = re.compile(rf"^CREATE\s+(OR\s+REPLACE\s+)?FUNCTION\s+({NAME})\s*\(([^)]*)\)", re.I | re.S)
PRIVATE = re.compile(rf"^REVOKE ALL ON FUNCTION ({NAME})\s*\([^)]*\) FROM PUBLIC$", re.I)
TABLE = re.compile(rf"^CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?({NAME})", re.I)
INDEX = re.compile(rf"^CREATE\s+(UNIQUE\s+)?INDEX\s.*?\sON\s+(?:ONLY\s+)?({NAME})", re.I | re.S)
ALTER_ADD = re.compile(rf"^ALTER\s+TABLE\s+(?:ONLY\s+)?(?:IF\s+EXISTS\s+)?{NAME}\s+(.*)$", re.I | re.S)
ADD_COLUMN = re.compile(r"^ADD\s+COLUMN\s+(?:IF\s+NOT\s+EXISTS\s+)?\S+\s+(.*)$", re.I | re.S)
CONSTRAINED = re.compile(r"\b(REFERENCES|CHECK|UNIQUE|PRIMARY\s+KEY|GENERATED)\b", re.I)
REAL_DEFAULT = re.compile(r"\bDEFAULT\s+(?!NULL\b)\S", re.I)
FLOOR = re.compile(r"^INSERT\s+INTO\s+(?:public\.)?schema_floor\s*\(\s*release\s*\)\s*VALUES\s*\(\s*(\d+)\s*\)$", re.I)
SIMPLE = [re.compile(r"^COMMENT\s+ON\s", re.I), re.compile(r"^GRANT\s", re.I)]


def statements(sql):
    out, cur, markers, i, n = [], [], [], 0, len(sql)

    def close():
        text = " ".join("".join(cur).split())
        if text:
            out.append((text, list(markers)))
        cur.clear()
        markers.clear()

    while i < n:
        if sql.startswith("--", i):
            j = sql.find("\n", i)
            j = n if j < 0 else j
            if not "".join(cur).strip():
                m = MARKER.match(sql[i:j].strip())
                if m:
                    markers.append((m.group(1), m.group(2)))
            i = j + 1
            continue
        if sql.startswith("/*", i):
            j = sql.find("*/", i + 2)
            i = n if j < 0 else j + 2
            cur.append(" ")
            continue
        if sql[i] == "'":
            j = i + 1
            while j < n:
                if sql.startswith("''", j):
                    j += 2
                elif sql[j] == "'":
                    break
                else:
                    j += 1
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
            close()
        else:
            cur.append(sql[i])
        i += 1
    close()
    return out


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


def bare(name):
    name = name.lower().replace('"', "")
    return name.split(".", 1)[1] if name.startswith("public.") else name


def functions(sql):
    found = {}
    for s, _ in statements(sql):
        m = FUNCTION.match(s)
        if m:
            found.setdefault(bare(m.group(2)), set()).add(signature(m.group(3)))
    return found


def judged(s, earlier, created, new_functions):
    m = TABLE.match(s)
    if m:
        created.add(bare(m.group(1)))
        return None
    m = INDEX.match(s)
    if m:
        if m.group(1) and bare(m.group(2)) not in created:
            return "a unique index on a table an earlier release writes can refuse its inserts"
        return None
    if any(p.match(s) for p in SIMPLE) or FLOOR.match(s):
        return None
    m = FUNCTION.match(s)
    if m:
        name, sig = bare(m.group(2)), signature(m.group(3))
        if name in earlier:
            return f"replaces {name} ({sig}; earlier {sorted(earlier[name])}), whose behaviour the previous release relies on"
        new_functions.add(name)
        return None
    revoke = PRIVATE.match(s)
    if revoke and bare(revoke.group(1)) in new_functions:
        return None
    m = ALTER_ADD.match(s)
    if m:
        bad = []
        for clause in top_level_commas(m.group(1)):
            c = ADD_COLUMN.match(clause)
            if not c:
                bad.append(clause[:60])
            elif CONSTRAINED.search(c.group(1)):
                bad.append(f"{clause[:60]} (a constraint an old insert can break)")
            elif re.search(r"\bNOT\s+NULL\b", c.group(1), re.I) and not REAL_DEFAULT.search(c.group(1)):
                bad.append(f"{clause[:60]} (NOT NULL without a DEFAULT)")
        return f"only ADD COLUMN, nullable or with a DEFAULT and no constraint: {bad}" if bad else None
    return "not an additive statement"


REVOKE_FUNCTION = re.compile(rf"^REVOKE ALL ON FUNCTION ({NAME})\s*\([^)]*\) FROM PUBLIC$", re.I)
INSERT_KIND = re.compile(r"^INSERT\s+INTO\s+(?:public\.)?record_kind\b", re.I)
PUBLIC_TABLE = r"(?:public\.)?([A-Za-z_][A-Za-z0-9_$]*)"
INSERT_TABLE = re.compile(rf"^(?i:INSERT\s+INTO)\s+{PUBLIC_TABLE}(?=[\s(])")
REVOKE_TABLE = re.compile(rf"^(?i:REVOKE\s+ALL\s+ON)\s+(?:(?i:TABLE)\s+)?{PUBLIC_TABLE}\s+(?i:FROM\s+PUBLIC)$")


def kind_of(s):
    if INSERT_KIND.match(s):
        return "insert into record_kind"
    m = INSERT_TABLE.match(s)
    if m:
        return f"insert into {m.group(1).lower()}"
    m = FUNCTION.match(s)
    if m and m.group(1):
        return f"replace function {bare(m.group(2))}"
    m = REVOKE_FUNCTION.match(s)
    if m:
        return f"revoke function {bare(m.group(1))}"
    m = REVOKE_TABLE.match(s)
    if m:
        return f"revoke table {m.group(1).lower()}"
    return None


def reviewed_problems(sql, entry, earlier):
    found = []
    digest = hashlib.sha256(sql.encode("utf-8")).hexdigest()
    if digest != entry["sha256"]:
        found.append(f"changed since it was reviewed: its hash is {digest}, the exception names {entry['sha256']}")
        return found
    created, new_functions = set(), set()
    for s, _ in statements(sql):
        why = judged(s, earlier, created, new_functions)
        if why and kind_of(s) not in entry["statements"]:
            found.append(f"{s[:80]}: {why}, and it is not one of the statement kinds reviewed: {entry['statements']}")
    return found


def problems_of(sql, earlier, version_number=None):
    found, created, new_functions = [], set(), set()
    parsed = statements(sql)
    floors = {int(f.group(1)) for f in (FLOOR.match(s) for s, _ in parsed) if f}
    for s, markers in parsed:
        why = judged(s, earlier, created, new_functions)
        kinds = {k for k, _ in markers}
        if "contract" in kinds and version_number is not None and version_number not in floors:
            found.append(f"{s[:80]}: a contract must raise the floor: INSERT INTO public.schema_floor (release) VALUES ({version_number})")
        if why and not kinds:
            found.append(f"{s[:80]}: {why}")
    return found


def version(path):
    return int(path.name[1:].split("__", 1)[0])


def check(root):
    fails, checked = [], 0
    for d in DIRS:
        files = sorted((root / d).glob("V*__*.sql"), key=version)
        names = {f"V{v}": sorted(f.name for f in group) for v, group in groupby(files, key=version)}
        for name, paths in names.items():
            if len(paths) > 1:
                fails.append(f"{d}: duplicate migration version {name}: {', '.join(paths)}")
        for old in GRANDFATHERED[d]:
            if old not in names:
                fails.append(f"{d}: grandfathered {old} is not there; the list names only migrations that exist")
        earlier = {}
        reviewed = REVIEWED.get(d, {})
        for old in reviewed:
            if old not in names:
                fails.append(f"{d}: reviewed {old} is not there; the list names only migrations that exist")
        for f in files:
            sql = f.read_text(encoding="utf-8")
            name = f"V{version(f)}"
            if name in reviewed:
                fails += [f"{d}/{f.name}: {p}" for p in reviewed_problems(sql, reviewed[name], earlier)]
            elif name not in GRANDFATHERED[d]:
                checked += 1
                fails += [f"{d}/{f.name}: {p}" for p in problems_of(sql, earlier, version(f))]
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
    reviewed = sum(len(v) for v in REVIEWED.values())
    print(f"PASS M1 migrations_are_additive_for_one_release: {checked} new migration(s) hold only additive statements, each other one reviewed by an '-- additive:' or '-- contract:' line that raises the floor; {grand} grandfathered (plan 1zn); {reviewed} reviewed exception(s) held to their file hash and statement kinds (plan 1zr)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
