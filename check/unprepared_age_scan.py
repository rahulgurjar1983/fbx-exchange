import shutil
import subprocess
import sys

SQL = r"""
\set ON_ERROR_STOP 1
WITH r AS (
  SELECT seq, kind, ((line::jsonb)->>'time')::timestamptz AS t, line::jsonb AS j FROM public.journal
), a AS (
  SELECT r.seq, r.t, r.j->'body'->>'id' AS id, r.j->'body'->>'attempt' AS attempt
  FROM r JOIN public.journal q ON q.seq = (r.j->'body'->>'id')::bigint AND q.kind = 'withdrawal_requested'
  WHERE r.kind = 'attempt_authorized' AND r.j->'body'->>'kind' IN ('send', 'bump')
), p AS (
  SELECT seq, j->'body'->>'id' AS id, j->'body'->>'attempt' AS attempt FROM r WHERE kind = 'withdrawal_prepared'
), aged AS (
  SELECT a.id, a.attempt, a.seq AS authorized, p.seq AS prepared,
    (SELECT max(r.t) FROM r WHERE r.seq BETWEEN a.seq AND coalesce(p.seq, (SELECT max(seq) FROM public.journal))) - a.t AS age
  FROM a LEFT JOIN p USING (id, attempt)
)
SELECT 'age', id, attempt, authorized, coalesce(prepared::text, ''), floor(extract(epoch FROM age) / 60)::bigint
FROM aged WHERE age > interval '60 minutes'
UNION ALL
SELECT 'snapshot', a.id, a.attempt, a.seq, s.seq::text, 0
FROM r s JOIN a ON a.seq < s.seq
WHERE s.kind = 'snapshot' AND (s.j->'body'->>'format') IN ('2', '5')
  AND NOT EXISTS (SELECT FROM p WHERE p.id = a.id AND p.attempt = a.attempt AND p.seq < s.seq)
ORDER BY 1, 4, 5;
"""


def main():
    args = sys.argv[1:]
    if not args:
        command = ["psql"]
    elif args[0] == "--" and len(args) > 1:
        command = args[1:]
    else:
        sys.exit("usage: unprepared_age_scan.py [-- PSQL_COMMAND...]  (default: psql, reading the libpq PG* variables)")
    if shutil.which(command[0]) is None:
        sys.exit(f"FAIL: {command[0]} is not on PATH: psql is required to read the journal")
    run = subprocess.run([*command, "-X", "-q", "-At", "-F", "\t", "-f", "-"], input=SQL, capture_output=True, text=True, check=False)
    if run.returncode != 0:
        sys.exit(f"FAIL: psql exited {run.returncode}: {run.stderr.strip()}")
    rows = [line.split("\t") for line in run.stdout.splitlines() if line]
    for check, withdrawal, attempt, authorized, prepared, minutes in rows:
        if check == "snapshot":
            print(f"FAIL snapshot at seq {prepared}: written while withdrawal {withdrawal} attempt {attempt} was authorized and unprepared (authorized at seq {authorized}); replay under plan 1zs may refuse this snapshot record until slice 15; this flag is conservative, so run the upgrade rehearsal and upgrade only if its replay takes the journal")
        elif prepared:
            print(f"FAIL withdrawal {withdrawal} attempt {attempt}: prepared at seq {prepared}, {minutes} minutes after its authorization at seq {authorized}; replay under plan 1zs R1 refuses it after the upgrade")
        else:
            print(f"FAIL withdrawal {withdrawal} attempt {attempt}: unprepared {minutes} minutes of record time after its authorization at seq {authorized}; after the upgrade R2 and R3 hold its rail until a cancel")
    if rows:
        sys.exit(f"{len(rows)} failed")
    print("PASS: no send or bump of a withdrawal is prepared, or left unprepared, more than 60 minutes of record time after its authorization, and no encoding-4 or encoding-5 snapshot record was written while one was unprepared")


if __name__ == "__main__":
    main()
