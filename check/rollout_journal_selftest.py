import argparse
import fcntl
import json
import os
import re
import select
import subprocess
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
AWS = ROOT / "deploy/aws"
ROLLOUT = AWS / "rollout"
LIBRARY = ROLLOUT / "journal.sh"
MIGRATIONS = ROOT / "crates/fbx-io/migrations"
JOURNAL_ACCESS = re.compile(
    r'\b(?:from|join|copy|into|update)\s+(?:"?public"?\.)?"?journal"?\b(?![-\w])', re.I
)
ROWS = 200000
QUERIES = {
    "head": (),
    "first": (),
    "hash": (1,),
    "prev": (2,),
    "state": (),
    "snapshots": (),
    "snapshot_format": (),
    "starts": (),
    "generation": (),
    "not_paid": ("'00000000000000000000000000000001'",),
    "record": (),
    "orders": (ROWS,),
    "chain": (ROWS - 100, ROWS),
    "copy": (ROWS - 100, ROWS),
}


def require(ok, message):
    if not ok:
        raise SystemExit(f"FAIL: {message}")


def shell(script, *args, **kwargs):
    return subprocess.run(
        ["bash", "-c", script, "fixture", *map(str, args)], text=True, capture_output=True, **kwargs
    )


def sql(name, args):
    result = shell(
        'source "$1"; shift; journal_statement "$@"', LIBRARY, name, *args,
        env={**os.environ, "FBX_ROLLOUT_JOURNAL_ROWS": "4096", "FBX_ROLLOUT_JOURNAL_TAIL_ROWS": "8192"},
    )
    require(result.returncode == 0 and result.stdout.strip(), f"{name} produced no SQL: {result.stderr}")
    return result.stdout.strip().removesuffix(";")


def no_inline_journal_sql():
    for path in sorted((ROLLOUT / "host").glob("*.sh")) + sorted(AWS.glob("pilot-smoke*.sh")):
        body = path.read_text()
        match = JOURNAL_ACCESS.search(body)
        require(match is None, f"{path.relative_to(ROOT)} executes journal SQL outside the bounded helper")
        require(not any("pg_dump" in line and "-d journal" in line and "--exclude-table-data=journal" not in line
                        for line in body.splitlines()),
                f"{path.relative_to(ROOT)} dumps journal rows outside the bounded helper")
    names = re.findall(r"^    ([a-z_]+)\)\s*(?:cat|printf)", LIBRARY.read_text(), re.M)
    require(set(names) == set(QUERIES), f"query coverage differs: {sorted(set(names) ^ QUERIES.keys())}")
    print("PASS: all live rollout journal SQL goes through the bounded helper")


def lock_interlock():
    with tempfile.TemporaryDirectory() as directory:
        marker = Path(directory) / "release.lock"
        env = {**os.environ, "FBX_RELEASE_LOCK": str(marker), "FBX_ROLLOUT_DUMP_WAIT": "0"}
        def rollout(mode):
            return subprocess.run(["bash", str(ROLLOUT / "host/lock.sh"), mode, "rollout-fixture"],
                                  env=env, capture_output=True, text=True, timeout=5)

        dump_source = (AWS / "pilot-ops.sh").read_text()
        definitions = dump_source.split('\nif [ -n "$ops_source" ]; then\n', 1)[0]
        dump = subprocess.Popen(["bash", "-c", definitions + "\njournal_dump_hold"], stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, text=True)
        try:
            require(select.select([dump.stdout], [], [], 5)[0]
                    and dump.stdout.readline().strip() == "DUMP_LOCK held", "dump did not hold its host lock")
            result = rollout("take")
            require(result.returncode != 0 and "journal dump is running" in result.stderr and not marker.exists(),
                    f"rollout acquired its marker during a dump: {result.stdout}{result.stderr}")
        finally:
            dump.stdin.close()
            dump.wait(timeout=5)
            dump.stdout.close()
            dump.stderr.close()
        require(rollout("take").returncode == 0 and marker.exists(), "rollout could not take a released dump lock")
        result = shell(definitions + "\njournal_dump_hold", env=env, timeout=5)
        require(result.returncode != 0 and "a release is open" in result.stderr, "dump acquired its lock during a rollout")
        require(rollout("drop").returncode == 0, "rollout could not drop its marker")
        with Path(f"{marker}.journal-dump").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    print("PASS: rollout and dump exclude each other and the host releases the lock on EOF")


HOST_OPTIONS = tuple(re.search(r'"PGOPTIONS=([^"]+)"', LIBRARY.read_text())[1]
                     .replace("$statement", "3000").replace("$lock", "250").removeprefix("-c ").split(" -c "))


def migrations():
    found = sorted(MIGRATIONS.glob("V*__*.sql"), key=lambda p: int(p.name[1:].split("__", 1)[0]))
    require(found, "no journal migrations found")
    return "".join(f"\\echo migration {p.name}\n" + p.read_text() + "\n" for p in found)


def postgres():
    pg_container = os.environ.get("FBX_TEST_PG")
    require(pg_container or os.environ.get("FBX_TEST_DATABASE_URL"), "no test PostgreSQL: run check/test_env.sh first")
    database = f"fbx_rollout_plans_{os.getpid()}"

    def psql(db, script, options=()):
        if pg_container:
            command = ["docker", "exec", "-i"]
            if options:
                command += ["-e", "PGOPTIONS=" + " ".join(f"-c {o}" for o in options)]
            command += [pg_container, "psql", "-U", "postgres", "-d", db]
            env = None
        else:
            url = os.environ["FBX_TEST_DATABASE_URL"].rsplit("/", 1)[0] + "/" + db
            command, env = ["psql", url], {**os.environ, "PGOPTIONS": " ".join(f"-c {o}" for o in options)}
        proc = subprocess.run(command + ["-XqAt", "-v", "ON_ERROR_STOP=1"], input=script, text=True, capture_output=True, timeout=300, env=env)
        require(proc.returncode == 0, f"psql on {db} failed: {proc.stderr[-2000:]}")
        return proc.stdout

    psql("postgres", f"CREATE DATABASE {database};")
    try:
        psql(database, migrations() + """
CREATE TABLE refinery_schema_history (version integer PRIMARY KEY, name text, applied_on text, checksum text);
INSERT INTO refinery_schema_history (version) VALUES (27);
INSERT INTO journal (seq, generation, line, hash, epoch)
SELECT n, decode(lpad((CASE WHEN n < 100000 THEN 1 ELSE 2 END)::text, 32, '0'), 'hex'),
       jsonb_build_object('kind', CASE WHEN n = 1 THEN 'launch' WHEN n = 100000 THEN 'format_upgrade'
          WHEN n % 50000 = 7 THEN 'snapshot' WHEN n = 199999 THEN 'attempt_resolved'
          WHEN n % 3 = 0 THEN 'order_accepted' WHEN n % 3 = 1 THEN 'fill' ELSE 'seal' END,
          'account', lpad(to_hex(n % 97), 32, '0'), 'body', jsonb_build_object('format', 4, 'outcome', 'paid'),
          'time', '2027-01-01T00:00:00.000000Z', 'seq', n)::text,
       sha256(convert_to(n::text, 'utf8')), 1
FROM generate_series(1, ROWS_HERE) n;
UPDATE archive_walk SET through = WALKED_HERE, through_hash = sha256(convert_to('WALKED_HERE', 'utf8')),
    through_generation = decode(lpad('2', 32, '0'), 'hex') WHERE id = 1;
INSERT INTO segment (first, last, generation, end_hash, epoch)
SELECT f, f + 99, decode(lpad('2', 32, '0'), 'hex'), sha256(convert_to('seg' || f, 'utf8')), 1 FROM generate_series(1, WALKED_HERE - 99, 100) f;
VACUUM ANALYZE journal;
VACUUM ANALYZE segment;
""".replace("ROWS_HERE", str(ROWS)).replace("WALKED_HERE", str(ROWS - 100)))
        def bounded_plans(statements):
            script = ""
            for name, statement in statements:
                if name == "copy":
                    statement = re.fullmatch(r"COPY \((.*)\) TO STDOUT", statement, re.S)[1]
                script += f"\\echo {name}\nEXPLAIN (FORMAT JSON, COSTS OFF) {statement};\n"
            out = psql(database, script, HOST_OPTIONS)
            decoder = json.JSONDecoder()
            for name, _ in statements:
                line, out = out.split("\n", 1)
                require(line == name, f"missing EXPLAIN for {name}: {line}")
                [plan], next_at = decoder.raw_decode(out)
                out = out[next_at:].lstrip()
                stack = [(plan["Plan"], None)]
                found = []
                while stack:
                    node, parent = stack.pop()
                    require(not (node.get("Relation Name") == "journal" and "Seq Scan" in node["Node Type"]), f"{name} plans a Seq Scan on journal")
                    if node.get("Relation Name") == "journal":
                        found.append((node, parent))
                    stack.extend((child, node) for child in node.get("Plans", ()))
                require(found, f"{name} produced no journal access plan")
                for node, parent in found:
                    require(node["Node Type"] in {"Index Scan", "Index Only Scan"}, f"{name} used {node['Node Type']} on journal")
                    require("Index Cond" in node or (parent or {}).get("Node Type") == "Limit",
                            f"{name} walks a whole journal index without a key range or a limit: {node}")
                print(f"PASS: {name} reads the journal by an index range or a limited index walk")

        bounded_plans([(name, sql(name, args)) for name, args in QUERIES.items()])
        evidence = psql(database, sql("record", ()) + ";\n", HOST_OPTIONS)
        require(f"J_GEN {'0' * 31}1,{'0' * 31}2" in evidence, evidence)
        require(f"J_HEAD {ROWS} count {ROWS}" in evidence, evidence)
        require("SEG max_last " in evidence and "WALK through " in evidence, evidence)
        orders = psql(database, sql("orders", (ROWS,)) + ";\n", HOST_OPTIONS).splitlines()
        require(0 < len(orders) <= 4096 and all(json.loads(o)["seq"] > ROWS - 4096 for o in orders), f"orders left its window: {len(orders)} rows")
        psql(database, f"DELETE FROM journal WHERE seq = {ROWS - 2};")
        evidence = psql(database, sql("record", ()) + ";\n", HOST_OPTIONS)
        require(f"J_HEAD {ROWS} count {ROWS - 1}" in evidence, f"a gap in the unarchived tail was missed: {evidence}")
        psql(database, f"UPDATE archive_walk SET through = 1000, through_hash = sha256(convert_to('1000', 'utf8')) WHERE id = 1;")
        bounded_plans([("record with the walk far behind", sql("record", ()))])
        evidence = psql(database, sql("record", ()) + ";\n", HOST_OPTIONS)
        require(f"J_HEAD {ROWS} count unproven beyond 1000 tail 8191 of 8192" in evidence,
                f"a walk far behind the head should leave the count unproven and still find the gap in the tail: {evidence}")
        psql(database, f"INSERT INTO journal (seq, generation, line, hash, epoch) VALUES ({ROWS - 2}, decode(lpad('2', 32, '0'), 'hex'), "
                       f"'{{\"kind\":\"seal\",\"seq\":{ROWS - 2}}}', sha256(convert_to('{ROWS - 2}', 'utf8')), 1);")
        evidence = psql(database, sql("record", ()) + ";\n", HOST_OPTIONS)
        require(f"J_HEAD {ROWS} count unproven beyond 1000 tail 8192 of 8192" in evidence and "WALK through 1000 breach NULL" in evidence,
                f"a walk far behind the head with a whole tail should prove the tail: {evidence}")
        psql(database, "UPDATE archive_walk SET breach = 'planted breach', breach_first = 900, breach_generation = decode(lpad('1', 32, '0'), 'hex') WHERE id = 1;")
        evidence = psql(database, sql("record", ()) + ";\n", HOST_OPTIONS)
        require(f"J_HEAD {ROWS} count unproven beyond 1000 tail 8192 of 8192" in evidence and "WALK through 1000 breach planted breach" in evidence,
                f"a walk with a breach should still give the head and name the breach: {evidence}")
        psql(database, "DELETE FROM archive_walk;")
        bounded_plans([("record with no walk row", sql("record", ()))])
        evidence = psql(database, sql("record", ()) + ";\n", HOST_OPTIONS)
        require(f"J_HEAD {ROWS} count unproven beyond 0 tail 8192 of 8192" in evidence and "WALK none" in evidence,
                f"no walk row should leave the count unproven and say WALK none: {evidence}")
        print("PASS: the record statement proves the head, the count and the generations on the real schema")
    finally:
        psql("postgres", f"DROP DATABASE IF EXISTS {database};")

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--static", action="store_true", help="check the SQL routing and host lock without PostgreSQL")
    args = parser.parse_args()
    no_inline_journal_sql()
    lock_interlock()
    if not args.static:
        postgres()
