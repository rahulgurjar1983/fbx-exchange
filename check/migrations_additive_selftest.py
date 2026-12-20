import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import migrations_additive as m

TIMER_V10 = """ALTER TABLE public.api_key ADD COLUMN cancel_after boolean NOT NULL DEFAULT false;
ALTER TABLE public.api_key ADD COLUMN creation_cancel_after boolean NOT NULL DEFAULT false;
CREATE TABLE public.cancel_after (
    account bytea PRIMARY KEY CHECK (octet_length(account) = 16),
    state text NOT NULL CHECK (state IN ('disarmed', 'armed', 'lapsing', 'held'))
);
"""
TIMER_V11 = "CREATE INDEX cancel_after_live ON public.cancel_after (account) WHERE state <> 'disarmed';\n"
FUNCTION_BODY = """CREATE OR REPLACE FUNCTION public.fbx_release(p_epoch bigint) RETURNS void
    LANGUAGE plpgsql AS $$
BEGIN
    UPDATE public.lease SET holder = '' WHERE id = 1; DROP TABLE nothing;
END $$;
"""
PASSING = {
    "the timer's V10": TIMER_V10,
    "the timer's V11": TIMER_V11,
    "a nullable column": "ALTER TABLE public.api_key ADD COLUMN note text;",
    "two columns in one ALTER": "ALTER TABLE public.api_key ADD COLUMN a text, ADD COLUMN b int NOT NULL DEFAULT 0;",
    "a unique index on a table this file creates": "CREATE TABLE public.t (id int); CREATE UNIQUE INDEX x ON public.t (id);",
    "a comment and a grant": "COMMENT ON TABLE public.api_key IS 'keys; and more'; GRANT SELECT ON public.api_key TO fbx_keys;",
    "a function replaced with its own arguments and a reviewed reason, ; and DROP inside its body": "-- additive: the body keeps what the previous release relies on\n" + FUNCTION_BODY,
    "a new function private by default": "CREATE FUNCTION public.fbx_private() RETURNS int LANGUAGE sql AS $$ SELECT 1 $$; REVOKE ALL ON FUNCTION public.fbx_private() FROM PUBLIC;",
    "a new function": "CREATE FUNCTION public.fbx_new(a bigint) RETURNS bigint LANGUAGE sql AS $$ SELECT a $$;",
    "a reviewed statement": "-- additive: the previous release never reads old_note\nALTER TABLE public.api_key DROP COLUMN old_note;",
    "a contract that raises the floor": "-- contract: drops secret, which releases before V901 read\nALTER TABLE public.api_key DROP COLUMN secret;\nCREATE TABLE IF NOT EXISTS public.schema_floor (release integer NOT NULL);\nINSERT INTO public.schema_floor (release) VALUES (901);",
    "a statement in a comment": "-- DROP TABLE x;\nCREATE TABLE y (id int);",
}
FAILING = {
    "a revoke on an older function": "REVOKE ALL ON FUNCTION public.fbx_release(bigint) FROM PUBLIC;",
    "DROP TABLE": "DROP TABLE public.api_key;",
    "DROP COLUMN": "ALTER TABLE public.api_key DROP COLUMN secret;",
    "a column renamed": "ALTER TABLE public.api_key RENAME COLUMN state TO status;",
    "a type changed": "ALTER TABLE public.api_key ALTER COLUMN state TYPE int USING 0;",
    "NOT NULL without DEFAULT": "ALTER TABLE public.api_key ADD COLUMN must text NOT NULL;",
    "NOT NULL set on an old column": "ALTER TABLE public.api_key ALTER COLUMN note SET NOT NULL;",
    "a constraint added": "ALTER TABLE public.api_key ADD CONSTRAINT c CHECK (true);",
    "an UPDATE of old rows": "UPDATE public.api_key SET state = 'revoked';",
    "a DELETE": "DELETE FROM public.api_key;",
    "a function's arguments changed": "CREATE OR REPLACE FUNCTION public.fbx_release(p_epoch bigint, p_more int) RETURNS void LANGUAGE sql AS $$ SELECT 1 $$;",
    "a function defined again without REPLACE": "CREATE FUNCTION public.fbx_release(p_epoch bigint) RETURNS void LANGUAGE sql AS $$ SELECT 1 $$;",
    "an empty reason": "-- additive:\nDROP TABLE public.api_key;",
    "a unique index on an old table": "CREATE UNIQUE INDEX x ON public.api_key (id);",
    "NOT NULL DEFAULT NULL": "ALTER TABLE public.api_key ADD COLUMN must text NOT NULL DEFAULT NULL;",
    "a new column with a CHECK": "ALTER TABLE public.api_key ADD COLUMN n int DEFAULT 0 CHECK (n > 5);",
    "a new column that REFERENCES": "ALTER TABLE public.api_key ADD COLUMN a bytea REFERENCES public.account (id);",
    "a new UNIQUE column": "ALTER TABLE public.api_key ADD COLUMN u int UNIQUE;",
    "a function replaced without a reviewed reason": FUNCTION_BODY,
    "a marker inside a function body": "CREATE FUNCTION public.f() RETURNS void LANGUAGE sql AS $$\n-- additive: forged\nSELECT 1 $$;\nDROP TABLE public.api_key;",
    "a marker inside a block comment": "/*\n-- additive: forged\n*/\nDROP TABLE public.api_key;",
    "a marker excuses only the next statement": "-- additive: the note column is unused\nALTER TABLE public.api_key DROP COLUMN note;\nDROP TABLE public.api_key;",
    "a contract that does not raise the floor": "-- contract: drops secret\nALTER TABLE public.api_key DROP COLUMN secret;",
    "a DO block": "DO $$ BEGIN DROP TABLE public.api_key; END $$;",
    "a dropped index": "DROP INDEX public.x;",
    "a truncate": "TRUNCATE public.api_key;",
}


def tree(tmp, extra=None, drop=None):
    root = Path(tmp) / "repo"
    for d in m.DIRS:
        shutil.copytree(m.ROOT / d, root / d)
    if drop:
        (root / drop).unlink()
    if extra:
        (root / "crates/fbx-io/migrations/V900__lease_release.sql").write_text(
            "-- additive: the fixture's own replacement, so later files meet an earlier definition\n"
            "CREATE OR REPLACE FUNCTION public.fbx_release(p_epoch bigint) RETURNS void LANGUAGE sql AS $$ SELECT 1 $$;\n", encoding="utf-8")
        (root / "crates/fbx-io/migrations/V901__next.sql").write_text(extra, encoding="utf-8")
    return root


V21 = "crates/fbx-io/migrations/V21__house_operation_kinds.sql"
REDEFINED_AGAIN = (
    "CREATE OR REPLACE FUNCTION public.fbx_append(p_epoch bigint, p_lines text[]) RETURNS void LANGUAGE sql AS $$ SELECT 1 $$;\n"
    "INSERT INTO public.record_kind (kind) VALUES ('another_kind');\n"
)
REVIEWED_V21_EDITS = {
    "V21 with a line added": lambda text: text + "\n-- one more line\n",
    "V21 with another insert of the allowed kind": lambda text: text + "\nINSERT INTO public.record_kind (kind) VALUES ('another_kind');\n",
    "V21 with a statement of a kind its exception does not allow": lambda text: text + "\nUPDATE public.record_kind SET kind = kind;\n",
    "V21 with its function body changed": lambda text: text.replace("CREATE OR REPLACE FUNCTION public.fbx_append", "CREATE OR REPLACE FUNCTION public.fbx_append ", 1),
}


KINDS = {
    "INSERT INTO public.record_kind (kind) VALUES ('a_kind')": "insert into record_kind",
    "INSERT INTO public.definition_attempt (id, first, last, epoch) VALUES (1, 0, 0, 0)": "insert into definition_attempt",
    'INSERT INTO "public"."Other" (id) VALUES (1)': None,
    'INSERT INTO "definition_attempt" (id) VALUES (1)': None,
    "INSERT INTO other.definition_attempt (id) VALUES (1)": None,
    "REVOKE ALL ON public.definition_attempt FROM PUBLIC": "revoke table definition_attempt",
    'REVOKE ALL ON "PUBLIC".definition_attempt FROM PUBLIC': None,
    'REVOKE ALL ON "public.definition_attempt" FROM PUBLIC': None,
    "REVOKE ALL ON other.definition_attempt FROM PUBLIC": None,
    "REVOKE ALL ON TABLE public.definition_attempt FROM PUBLIC": "revoke table definition_attempt",
    "REVOKE ALL ON FUNCTION public.fbx_note_definition_attempt(bigint, bigint, bigint) FROM PUBLIC": "revoke function fbx_note_definition_attempt",
    "REVOKE SELECT ON public.definition_attempt FROM PUBLIC": None,
    "UPDATE public.definition_attempt SET first = 0": None,
}


def edited(tmp, edit=None, add=None):
    root = Path(tmp) / "repo"
    for d in m.DIRS:
        shutil.copytree(m.ROOT / d, root / d)
    if edit:
        path = root / V21
        path.write_text(edit(path.read_text(encoding="utf-8")), encoding="utf-8")
    if add:
        (root / "crates/fbx-io/migrations/V902__again.sql").write_text(add, encoding="utf-8")
    return root


def own():
    reviewed = getattr(m, "REVIEWED", {})
    found = 0
    for d in m.DIRS:
        for f in (m.ROOT / d).glob("V*__*.sql"):
            name = f"V{m.version(f)}"
            if name not in m.GRANDFATHERED[d] and name not in reviewed.get(d, {}):
                found += 1
    return found


def main():
    fails = []
    new = own()
    reviewed = getattr(m, "REVIEWED", {}).get("crates/fbx-io/migrations", {})
    if "V21" not in reviewed:
        fails.append("V21 is not a reviewed exception: it names no statement kinds, reason and file hash")
    if "V21" in m.GRANDFATHERED["crates/fbx-io/migrations"]:
        fails.append("V21 is still grandfathered, so any later edit of it goes unchecked")
    for statement, want in KINDS.items():
        got = m.kind_of(statement)
        if got != want:
            fails.append(f"the statement kind of '{statement}' is {got!r}, not {want!r}")
    real, checked = m.check(m.ROOT)
    if real or checked != new:
        fails.append(f"the repo as it is: {real}, {checked} checked (want none and {new}: every migration but the {new} new ones is grandfathered or reviewed, and each new one is judged)")
    with tempfile.TemporaryDirectory() as tmp:
        for name, sql in PASSING.items():
            problems, checked = m.check(tree(f"{tmp}/{len(fails)}p{abs(hash(name))}", sql))
            if problems or checked != new + 2:
                fails.append(f"passing case '{name}' failed: {problems}")
        for name, sql in FAILING.items():
            problems, _ = m.check(tree(f"{tmp}/{len(fails)}f{abs(hash(name))}", sql))
            if not problems:
                fails.append(f"failing case '{name}' passed")
        for name, edit in REVIEWED_V21_EDITS.items():
            problems, _ = m.check(edited(f"{tmp}/e{abs(hash(name))}", edit=edit))
            if not any("V21" in p for p in problems):
                fails.append(f"a reviewed migration that changed was not caught: '{name}': {problems}")
        problems, _ = m.check(edited(f"{tmp}/again", add=REDEFINED_AGAIN))
        if not any("V902" in p and "fbx_append" in p for p in problems):
            fails.append(f"a new migration that redefines V21's function without a reviewed exception was not caught: {problems}")
        problems, checked = m.check(edited(f"{tmp}/as-is"))
        if problems or checked != new:
            fails.append(f"the reviewed V21 as it is: {problems}, {checked} checked (want none and {new})")
        problems, _ = m.check(tree(f"{tmp}/stale", drop="crates/fbx-api/migrations/V9__pending_change_position.sql"))
        if not any("grandfathered V9" in p for p in problems):
            fails.append(f"a grandfathered migration that is gone was not named: {problems}")
    for f in fails:
        print(f"FAIL: {f}")
    if fails:
        return 1
    print(f"PASS migrations_additive_selftest: the repo passes with every migration grandfathered, reviewed (V21 by its file hash) or checked, a changed V21 and a new function redefinition fail; {len(PASSING)} additive files pass (the timer's V10 and V11 among them) and {len(FAILING)} planted ones fail, and a stale grandfathered name fails")
    return 0


if __name__ == "__main__":
    sys.exit(main())
