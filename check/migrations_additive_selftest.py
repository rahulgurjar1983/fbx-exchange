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
    "a unique index": "CREATE UNIQUE INDEX x ON public.api_key (id);",
    "a comment and a grant": "COMMENT ON TABLE public.api_key IS 'keys; and more'; GRANT SELECT ON public.api_key TO fbx_keys;",
    "a function replaced with its own arguments, ; and DROP inside its body": FUNCTION_BODY,
    "a new function": "CREATE FUNCTION public.fbx_new(a bigint) RETURNS bigint LANGUAGE sql AS $$ SELECT a $$;",
    "a reasoned exception": "-- additive: the previous release never reads old_note\nALTER TABLE public.api_key DROP COLUMN old_note;",
    "a statement in a comment": "-- DROP TABLE x;\nCREATE TABLE y (id int);",
}
FAILING = {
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
            "CREATE OR REPLACE FUNCTION public.fbx_release(p_epoch bigint) RETURNS void LANGUAGE sql AS $$ SELECT 1 $$;\n", encoding="utf-8")
        (root / "crates/fbx-io/migrations/V901__next.sql").write_text(extra, encoding="utf-8")
    return root


def main():
    fails = []
    real, checked = m.check(m.ROOT)
    if real or checked != 0:
        fails.append(f"the repo as it is: {real}, {checked} checked (want none and 0: every existing migration is grandfathered)")
    with tempfile.TemporaryDirectory() as tmp:
        for name, sql in PASSING.items():
            problems, checked = m.check(tree(f"{tmp}/{len(fails)}p{abs(hash(name))}", sql))
            if problems or checked != 2:
                fails.append(f"passing case '{name}' failed: {problems}")
        for name, sql in FAILING.items():
            problems, _ = m.check(tree(f"{tmp}/{len(fails)}f{abs(hash(name))}", sql))
            if not problems:
                fails.append(f"failing case '{name}' passed")
        problems, _ = m.check(tree(f"{tmp}/stale", drop="crates/fbx-api/migrations/V9__pending_change_position.sql"))
        if not any("grandfathered V9" in p for p in problems):
            fails.append(f"a grandfathered migration that is gone was not named: {problems}")
    for f in fails:
        print(f"FAIL: {f}")
    if fails:
        return 1
    print(f"PASS migrations_additive_selftest: the repo passes with every existing migration grandfathered; {len(PASSING)} additive files pass (the timer's V10 and V11 among them) and {len(FAILING)} planted ones fail, and a stale grandfathered name fails")
    return 0


if __name__ == "__main__":
    sys.exit(main())
