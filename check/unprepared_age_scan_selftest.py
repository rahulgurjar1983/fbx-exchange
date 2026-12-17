import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCAN = ROOT / "check" / "unprepared_age_scan.py"
MAINNET = ROOT / "crates" / "fbx-journal" / "tests" / "record_lines_mainnet.json"
IMAGE = "postgres:17.6@sha256:00bc86618629af00d2937fdc5a5d63db3ff8450acf52f0636ec813c7f4902929"
TABLE = "CREATE TABLE public.journal (seq bigint PRIMARY KEY, line text NOT NULL, kind text GENERATED ALWAYS AS ((line::jsonb) ->> 'kind') STORED)"
LATE = "2026-11-21T02:45:00.000000Z"


def docker(*args, input=None, check=True):
    return subprocess.run(["docker", *args], input=input, capture_output=True, text=True, check=check, timeout=120)


def lines():
    return [item["line"] for item in json.loads(MAINNET.read_text())["journals"][0]["lines"]]


def planted_late(records):
    out = []
    for line in records:
        record = json.loads(line)
        if record["kind"] == "withdrawal_prepared" and record["body"]["id"] == 37:
            record["time"] = LATE
            line = json.dumps(record, separators=(",", ":"))
        out.append(line)
    return out


def planted_unprepared(records):
    out = []
    for line in records:
        record = json.loads(line)
        if record["kind"] == "withdrawal_prepared" and record["body"]["id"] == 37:
            record["kind"] = "clock_sample"
            record["body"] = {"error_ns": 0, "offset_ns": 0}
            record["account"] = None
            record["time"] = LATE
            line = json.dumps(record, separators=(",", ":"))
        out.append(line)
    return out


def planted_snapshot(records, after_kind, format):
    out = []
    for line in records:
        out.append(line)
        record = json.loads(line)
        if record["kind"] == after_kind and record["body"]["id"] == 37:
            snapshot = {"account": None, "body": {"covers_gen": record["gen"], "covers_seq": len(out), "digest": "00" * 32, "format": format}, "fmt": 2, "gen": record["gen"], "kind": "snapshot", "prev": "00" * 32, "time": record["time"]}
            out.append(json.dumps(snapshot, separators=(",", ":")))
    return out


def load(name, records):
    docker("exec", "-i", name, "psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", "DROP TABLE IF EXISTS public.journal")
    docker("exec", "-i", name, "psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", TABLE)
    rows = "".join(f"{seq}\t{line.replace(chr(92), chr(92) * 2)}\n" for seq, line in enumerate(records, 1))
    docker("exec", "-i", name, "psql", "-X", "-q", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", "\\copy public.journal (seq, line) FROM STDIN", input=rows)


def scan(*command, env=None):
    return subprocess.run([sys.executable, "-I", str(SCAN), *command], capture_output=True, text=True, env=env, timeout=120)


def main():
    if shutil.which("docker") is None:
        sys.exit("FAIL: docker is required")
    if not SCAN.is_file():
        sys.exit(f"FAIL: {SCAN.relative_to(ROOT)} does not exist")
    failures = []
    with tempfile.TemporaryDirectory() as empty:
        missing = scan(env={"PATH": empty})
        if missing.returncode == 0 or "psql is required" not in missing.stdout + missing.stderr:
            failures.append(f"with no psql on PATH the scan did not fail hard naming psql: rc {missing.returncode}, {missing.stdout + missing.stderr!r}")
    name = f"fbx-age-scan-{os.getpid()}-{int(time.time() * 1000)}"
    docker("run", "-d", "--name", name, "--label", f"fbx.test-env.root={ROOT}", "--tmpfs", "/var/lib/postgresql/data:rw,size=256m", "-e", "POSTGRES_PASSWORD=fbxtest", IMAGE)
    try:
        for _ in range(240):
            if docker("exec", name, "pg_isready", "-h", "127.0.0.1", "-U", "postgres", check=False).returncode == 0:
                break
            time.sleep(0.5)
        else:
            sys.exit(f"FAIL: PostgreSQL in {name} never became ready")
        psql = ["--", "docker", "exec", "-i", name, "psql", "-U", "postgres"]
        no_table = scan(*psql)
        if no_table.returncode == 0:
            failures.append(f"a database with no journal table passed: {no_table.stdout!r}")
        records = lines()
        load(name, records)
        clean = scan(*psql)
        if clean.returncode != 0 or not clean.stdout.startswith("PASS"):
            failures.append(f"the mainnet vectors' journal was not passed: rc {clean.returncode}, {clean.stdout + clean.stderr!r}")
        load(name, planted_late(records))
        late = scan(*psql)
        if late.returncode == 0 or "FAIL withdrawal 37 attempt 1: prepared at seq 40, 64 minutes after its authorization at seq 39" not in late.stdout:
            failures.append(f"a preparation 64 minutes after its authorization was not flagged: rc {late.returncode}, {late.stdout + late.stderr!r}")
        load(name, planted_unprepared(records))
        unprepared = scan(*psql)
        if unprepared.returncode == 0 or "FAIL withdrawal 37 attempt 1: unprepared" not in unprepared.stdout:
            failures.append(f"an unprepared send past 60 minutes of record time was not flagged: rc {unprepared.returncode}, {unprepared.stdout + unprepared.stderr!r}")
        for format in (2, 5):
            load(name, planted_snapshot(records, "attempt_authorized", format))
            held = scan(*psql)
            if held.returncode == 0 or "FAIL snapshot at seq 40: written while withdrawal 37 attempt 1 was authorized and unprepared" not in held.stdout:
                failures.append(f"an encoding-{format} snapshot record written while a send was authorized and unprepared was not flagged: rc {held.returncode}, {held.stdout + held.stderr!r}")
            load(name, planted_snapshot(records, "withdrawal_prepared", format))
            prepared = scan(*psql)
            if prepared.returncode != 0 or not prepared.stdout.startswith("PASS"):
                failures.append(f"an encoding-{format} snapshot record written after the send's preparation was flagged: rc {prepared.returncode}, {prepared.stdout + prepared.stderr!r}")
    finally:
        docker("rm", "-f", name, check=False)
    if failures:
        for failure in failures:
            print(f"FAIL: {failure}")
        sys.exit(1)
    print("PASS: the unprepared-age scan fails hard without psql or a journal table, passes the mainnet vectors' journal, flags a preparation 64 minutes after its authorization and an unprepared send past 60 minutes of record time, and flags an encoding-2 or encoding-5 snapshot record written while a send was authorized and unprepared")


if __name__ == "__main__":
    main()
