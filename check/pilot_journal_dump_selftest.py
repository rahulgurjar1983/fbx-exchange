import gzip
import hashlib
import http.server
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SCRIPT = ROOT / "deploy" / "aws" / "pilot-ops.sh"
BACKUP = ROOT / "deploy" / "aws" / "rollout" / "host" / "backup.sh"
ROLLOUT_JOURNAL = BACKUP.parents[1] / "journal.sh"
sys.path.insert(0, str(HERE))
import journal_dump as jd

HOST = "203.0.113.10"
CONTAINER = "0123456789ab"
FAILS = []
CASES = [0]

SSH = r"""#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_SSH_LOG"
while [ "$#" -gt 0 ] && [ "$1" != sudo ]; do shift; done
[ "$1 $2" = "sudo -n" ] || { echo "the command is not run through sudo -n" >&2; exit 97; }
shift 2
[ "$1 $2 $3" = "bash -s --" ] || { echo "the host command is not bash -s -- <args>" >&2; exit 98; }
cd "$FAKE_HOST_ROOT" || exit 96
TMPDIR="$FAKE_HOST_ROOT" exec "$@"
"""

DOCKER = r"""#!/usr/bin/env bash
printf 'docker %s\n' "$*" >> "$FAKE_STATE/docker.log"
case "$1" in
  ps)
    [ "$*" = "ps -q --filter label=com.docker.compose.project=fbx --filter label=com.docker.compose.service=postgres" ] || { echo "fake docker: unexpected $*" >&2; exit 2; }
    echo "$FAKE_CONTAINER"
    exit 0 ;;
  exec) shift ;;
  *) echo "fake docker: only ps and exec are known, not $1" >&2; exit 2 ;;
esac
user=root
input=no
envs=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    -i) input=yes; shift ;;
    -u) user="$2"; shift 2 ;;
    -e) envs+=("$2"); shift 2 ;;
    -*) echo "fake docker: exec option $1" >&2; exit 125 ;;
    *) break ;;
  esac
done
[ "$1" = "$FAKE_CONTAINER" ] || { echo "fake docker: no container $1" >&2; exit 1; }
shift
[ "$user" = postgres ] || { echo "fake docker: the dump runs as postgres, not $user" >&2; exit 126; }
for e in "${envs[@]}"; do export "$e"; done
export FAKE_INPUT="$input"
exec python3 -I "$FAKE_BIN/container.py" "$@"
"""

CONTAINER_PY = r'''
import os, re, sys, time
state = os.environ["FAKE_STATE"]
argv = sys.argv[1:]
def log(name, text):
    with open(os.path.join(state, name), "a") as f:
        f.write(text + "\n")
def fail(text, code=1):
    sys.stderr.write(text + "\n")
    sys.exit(code)
if argv[:2] == ["sh", "-c"]:
    sys.exit(1 if os.path.exists(os.path.join(state, "no-tools")) else 0)
niced = argv[:5] == ["nice", "-n", "19", "ionice", "-c"] and argv[5:6] == ["3"]
tool = argv[6:] if niced else argv
if not tool:
    fail("fake container: no command")
if tool[0] == "pg_dump":
    if not niced:
        fail("fake container: pg_dump runs under nice 19 and ionice idle")
    args = tool[1:]
    if "-Fc" not in args or "--lock-wait-timeout=2s" not in args or "-d" not in args:
        fail(f"fake container: pg_dump {args} lacks -Fc, --lock-wait-timeout=2s or -d")
    db = args[args.index("-d") + 1]
    if db == "journal" and args[args.index("-Fc") + 1:args.index("-Fc") + 4] != ["-Z", "1", "--exclude-table-data=journal"]:
        fail("fake container: the journal's dump leaves out the journal's rows as the host backup does")
    opts = os.environ.get("PGOPTIONS", "")
    if "default_transaction_read_only=on" not in opts:
        fail("fake container: pg_dump runs with default_transaction_read_only=on")
    log("dumps.log", db)
    sys.stdout.buffer.write(b"PGDMP" + db.encode() + bytes(range(256)) * 8)
    sys.exit(0)
if tool[0] != "psql":
    fail(f"fake container: unknown command {tool}")
args = tool[1:]
if args[:3] != ["-X", "-q", "-tA"]:
    fail(f"fake container: psql {args} does not start with -X -q -tA")
if "-c" in args:
    sql = args[args.index("-c") + 1]
    log("cancel.log", os.environ.get("PGOPTIONS", "") + " | " + sql)
    if "pg_cancel_backend" in sql:
        open(os.path.join(state, "cancelled"), "a").close()
    sys.exit(0)
if "-f" not in args:
    if os.environ.get("FAKE_INPUT") != "yes" or "default_transaction_read_only=on" not in os.environ.get("PGOPTIONS", ""):
        fail("fake container: the watcher reads its queries from stdin in read-only sessions")
    for q in sys.stdin:
        log("watch.log", q.strip())
        if "pg_cancel_backend" in q and "pg_blocking_pids" in q and os.path.exists(os.path.join(state, "blocked")):
            open(os.path.join(state, "cancelled"), "a").close()
            sys.stdout.write("CANCELLED t\n")
            sys.stdout.flush()
    sys.exit(0)
if args[args.index("-f") + 1] != "-" or os.environ.get("FAKE_INPUT") != "yes":
    fail("fake container: the copy's script comes on stdin")
if not niced:
    fail("fake container: the copy's psql runs under nice 19 and ionice idle")
if "ON_ERROR_STOP=1" not in args or args[args.index("-d") + 1] != "journal":
    fail("fake container: the copy's psql stops on the first error and reads the journal")
app = os.environ.get("PGAPPNAME", "")
script = sys.stdin.read()
log("script.sql", script)
log("app.log", app)
lines = script.splitlines()
m = re.fullmatch(r"BEGIN ISOLATION LEVEL (READ COMMITTED|REPEATABLE READ|SERIALIZABLE)(, READ ONLY)?;", lines[0] if lines else "")
isolation = m.group(1).lower() if m else "read committed"
read_only = "on" if m and m.group(2) else "off"
lock = re.search(r"^SET LOCAL lock_timeout = '([^']+)';$", script, re.M)
timeout = "53min" if re.search(r"^SELECT set_config\('statement_timeout', .*, true\) AS dump_statement_timeout \\gset$", script, re.M) else "0"
if "\\! renice -n 19 -p" in script and os.path.exists(os.path.join(state, "renice-fails")):
    sys.stderr.write("FAIL: renice or ionice of the copy's database process failed; nothing was copied\n")
    sys.exit(0)
copy = os.environ["FAKE_COPY_SQL"]
if copy not in lines:
    fail("ERROR:  the stand-in answers only the host backup's COPY with seq > 0", 3)
rows = open(os.environ["FAKE_ROWS"], "rb").read().splitlines(keepends=True)
delay = float(os.environ.get("FAKE_ROW_DELAY", "0"))
last = rows[-1].split(b"\t")
head = last[3].decode()
head = head[3:] if head.startswith("\\\\x") else head
out = sys.stdout.buffer
try:
    out.write(f"FBX-DUMP-BEGIN\t1\t{len(rows)}\t{head}\t{isolation}\t{read_only}\t{lock.group(1) if lock else '0'}\t{timeout}\t2027-01-01T00:00:00Z\n".encode())
    for row in rows:
        if os.path.exists(os.path.join(state, "cancelled")):
            out.flush()
            fail("ERROR:  canceling statement due to user request", 3)
        out.write(row)
        if delay:
            out.flush()
            time.sleep(delay)
    out.write(b"FBX-DUMP-END\n")
    out.flush()
except BrokenPipeError:
    sys.exit(141)
'''


def need(cond, what):
    CASES[0] += 1
    if not cond:
        FAILS.append(what)
        print(f"FAIL {what}", flush=True)


def copy_escape(text):
    return text.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n")


def make_rows(n, pad=40, break_at=None):
    out, prev = [], "0" * 64
    for i in range(1, n + 1):
        line = json.dumps({"kind": "clock_sample", "note": "a\\b\tc", "pad": "x" * pad, "prev": prev, "seq": i}, separators=(",", ":"))
        h = hashlib.sha256(line.encode()).hexdigest()
        shown = ("f" * 64) if i == break_at else h
        out.append(f"{i}\t\\\\x{'ab' * 16}\t{copy_escape(line)}\t\\\\x{shown}\t3\n")
        prev = h
    return "".join(out).encode()


class Health(http.server.BaseHTTPRequestHandler):
    answers = []
    seen = []

    def do_GET(self):
        Health.seen.append(self.path)
        code = Health.answers.pop(0) if Health.answers else 200
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b"{}")

    def log_message(self, *a):
        pass


class Box:
    def __init__(self, tmp, port):
        self.tmp = tmp
        self.bin, self.config, self.state, self.host, self.out = (tmp / n for n in ("bin", "config", "state", "host", "out"))
        for d in (self.bin, self.config, self.state, self.host, self.out):
            d.mkdir()
        for name, text in (("ssh", SSH), ("docker", DOCKER)):
            (self.bin / name).write_text(text)
            (self.bin / name).chmod(0o755)
        (self.bin / "container.py").write_text(CONTAINER_PY)
        (self.config / "pilot-exchange-known_hosts").write_text(f"{HOST} ssh-ed25519 AAAA\n")
        self.rows = tmp / "rows.copy"
        self.port = port

    def reset(self, rows, **flags):
        for d in (self.state, self.out):
            shutil.rmtree(d)
            d.mkdir()
        self.rows.write_bytes(rows)
        for name in flags.get("files", ()):
            (self.state / name).touch()
        Health.answers, Health.seen = list(flags.get("answers", ())), []

    def run(self, *args, delay=0, lock=None, timeout=120):
        copy = re.search(r'"(COPY \(SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > \$2 AND seq <= \$3 ORDER BY seq\) TO STDOUT;)"',
                         ROLLOUT_JOURNAL.read_text())
        if copy is None:
            raise AssertionError("the host backup does not export the bounded journal COPY")
        dump_copy = copy[1].replace("$2 AND seq <= $3", "0")
        env = {**os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE_SSH_LOG": str(self.state / "ssh.log"), "FAKE_STATE": str(self.state),
               "FAKE_BIN": str(self.bin), "FAKE_HOST_ROOT": str(self.host), "FAKE_CONTAINER": CONTAINER, "FAKE_ROWS": str(self.rows),
               "FAKE_ROW_DELAY": str(delay), "FAKE_COPY_SQL": dump_copy, "FBX_PILOT_CONFIG": str(self.config),
               "FBX_PILOT_ORIGIN": f"http://127.0.0.1:{self.port}", "FBX_RELEASE_LOCK": str(lock or self.tmp / "no-release.lock")}
        env.pop("FBX_PROJECT", None)
        t0 = time.monotonic()
        r = subprocess.run(["bash", str(SCRIPT), "journal-dump", *args], env=env, capture_output=True, text=True, timeout=timeout, check=False,
                           stdin=subprocess.DEVNULL, cwd=self.tmp)
        r.elapsed = time.monotonic() - t0
        return r

    def read(self, name):
        p = self.state / name
        return p.read_text() if p.exists() else ""

    def left(self):
        return sorted(p.name for p in self.out.iterdir())


def the_dry_run_changes_nothing(box):
    box.reset(make_rows(5))
    out = box.out / "j.copy.gz"
    r = box.run("--out", str(out))
    need(r.returncode == 0, f"the dry run ends 0: {r.returncode} {r.stderr[-300:]}")
    need("dry run" in r.stdout and "run it with --apply" in r.stdout, f"the dry run says what it would do: {r.stdout[-400:]}")
    need("REPEATABLE READ, READ ONLY" in r.stdout and "lock_timeout 2s" in r.stdout and "4194304 bytes a second (4M)" in r.stdout,
         "the dry run names the isolation, the lock timeout and the default rate of 4 MiB a second")
    need(box.read("ssh.log") == "" and box.read("docker.log") == "" and Health.seen == [], "the dry run reaches neither the host nor the health route")
    need(box.left() == [] and list(box.host.iterdir()) == [], "the dry run writes no file")


def the_refusals(box):
    box.reset(make_rows(5))
    for args, words, what in ((["--out", str(box.out / "j.gz")], "usage:", "an output not named <name>.copy.gz"),
                              (["--out", str(box.out / "j.copy.gz"), "--rate", "5X"], "usage:", "a rate that is not bytes with K or M"),
                              (["--out", str(box.out / "j.copy.gz"), "--rate", "65M"], "usage:", "a rate over 64M"),
                              (["--out", str(box.tmp / "nowhere" / "j.copy.gz")], "does not exist", "an output in a missing directory"),
                              (["--apply"], "usage:", "no --out")):
        r = box.run(*args)
        need(r.returncode != 0 and words in r.stderr, f"{what} is refused: {r.returncode} {r.stderr[-300:]}")
    (box.out / "j.identity.dump").write_bytes(b"x")
    r = box.run("--out", str(box.out / "j.copy.gz"), "--apply")
    need(r.returncode != 0 and "never overwrites" in r.stderr and box.read("ssh.log") == "", "an existing file beside the output is refused before the host is reached")
    need(jd.parse_rate("4M") == 4 * 1024 * 1024 and jd.parse_rate("64K") == 65536, "4M and 64K are binary multiples")
    box.reset(make_rows(5))
    lock = box.tmp / "release.lock"
    lock.write_text("p99 2027-01-01T00:00:00Z\n")
    r = box.run("--out", str(box.out / "j.copy.gz"), "--apply", lock=lock)
    lock.unlink()
    need(r.returncode != 0 and "a release is open" in r.stderr and "psql" not in box.read("docker.log"), f"an open release stops the dump before any read: {r.stderr[-300:]}")
    need(box.left() == [], f"a refused dump leaves no file: {box.left()}")


def the_dump_arrives_whole(box):
    rows = make_rows(300)
    box.reset(rows)
    out = box.out / "j.copy.gz"
    r = box.run("--out", str(out), "--rate", "64M", "--apply")
    need(r.returncode == 0, f"the dump ends 0: {r.returncode} {r.stderr[-800:]}")
    need(box.left() == sorted(["j.copy.gz", "j.manifest.json", "j.identity.dump", "j.kratos.dump", "j.journal-except-journal-rows.dump"]),
         f"the dump leaves the copy, the three database dumps and the manifest, and no part file: {box.left()}")
    if r.returncode != 0:
        return
    manifest = json.loads((box.out / "j.manifest.json").read_text())
    need(gzip.decompress(out.read_bytes()) == rows, "the copy is the host backup's copy format, gzipped on the operator's side")
    need(manifest["rows"] == 300 and manifest["first_seq"] == 1 and manifest["last_seq"] == 300 and manifest["copy"]["copy_bytes"] == len(rows)
         and manifest["copy"]["copy_sha256"] == hashlib.sha256(rows).hexdigest() and manifest["copy"]["sha256"] == hashlib.sha256(out.read_bytes()).hexdigest()
         and manifest["copy"]["bytes"] == out.stat().st_size and manifest["head_hash"] == rows.splitlines()[-1].split(b"\t")[3].decode()[3:],
         f"the manifest holds the rows, first and last row, head hash, bytes and SHA-256: {manifest}")
    need(manifest["isolation"] == "repeatable read" and manifest["read_only"] == "on" and manifest["lock_timeout"] == "2s",
         "the manifest records the transaction's isolation, read-only state and lock timeout as the database reported them")
    need(manifest["copy"]["columns"] == ["seq", "generation", "line", "hash", "epoch"] and manifest["copy"]["as"] == "journal-rows-from-0.copy",
         "the copy's columns and name are the host backup's")
    got, _ = jd.verify(out)
    need(got == manifest, "the dump verifies against its own manifest")
    dest = box.tmp / "expanded.copy"
    dest.unlink(missing_ok=True)
    need(jd.expand(out, manifest, dest) == {"rows": 300, "first_seq": 1, "last_seq": 300, "head_hash": manifest["head_hash"]} and dest.read_bytes() == rows,
         "the copy expands to the exact rows with its chain verified from row 1")
    script = box.read("script.sql")
    lines = script.strip().splitlines()
    need(lines[:1] == ["BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY;"], f"the copy's first statement opens one repeatable-read, read-only transaction: {lines[:1]}")
    need(lines.count("COMMIT;") == 1 and lines[-1] == "COMMIT;" and not re.search(r"^\s*(BEGIN|START TRANSACTION|COMMIT|ROLLBACK)\b", "\n".join(lines[1:-1]), re.M | re.I),
         "the header, the copy and the end marker run inside that one transaction")
    need("SET LOCAL lock_timeout = '2s';" in lines and "SET LOCAL temp_file_limit = 0;" in lines and "SET LOCAL enable_sort = off;" in lines
         and "SET LOCAL enable_seqscan = off;" in lines, "lock_timeout 2s, no temp file and no sort: the copy reads the primary key in order")
    need(re.search(r"statement_timeout', \(\(600 \+ 2 \* pg_table_size\('public\.journal'\) / 67108864\) \* 1000\)::text, true\)", script) is not None,
         "the statement timeout is 600 s plus twice the table's size at the rate, local to the transaction")
    need(not re.search(r"\b(INSERT|UPDATE|DELETE|CREATE|ALTER|DROP|TRUNCATE|GRANT|REVOKE|LOCK|VACUUM|CLUSTER|REINDEX|TEMP|TEMPORARY|pg_export_snapshot)\b", script, re.I),
         "the script writes nothing, changes no schema, takes no explicit lock and makes no temp table")
    need('\\! renice -n 19 -p "$FBX_DUMP_PID" >/dev/null && ionice -c 3 -p "$FBX_DUMP_PID"' in lines and "\\if :SHELL_ERROR" in lines,
         "the copy's own database process is set to nice 19 and ionice idle, and the copy stops if that fails")
    need(box.read("app.log").startswith("fbx-journal-dump-"), "the copy's session is named, so the watcher and the cleanup find it")
    need(box.read("dumps.log").split() == ["identity", "kratos", "journal"], "identity, kratos and the journal without its rows are dumped before the rows")
    docker = box.read("docker.log")
    need(" cp " not in docker and "docker run" not in docker and "docker exec -i -u postgres" in docker, "the host side uses only docker ps and docker exec as postgres")
    need(list(box.host.iterdir()) == [], "nothing is written in the host's working or temporary directory")
    ssh = box.read("ssh.log")
    need(ssh.count("sudo -n bash -s -- journal-dump-db") == 3 and ssh.count("sudo -n bash -s -- journal-dump-rows 67108864") == 1
         and ssh.count("sudo -n bash -s -- journal-dump-lock") == 1
         and "StrictHostKeyChecking=yes" in ssh and "BatchMode=yes" in ssh, f"five ssh calls with the pinned host key: {ssh}")
    need(Health.seen and all(p == "/v1/live" for p in Health.seen), f"the health route is /v1/live: {Health.seen}")
    need("pg_cancel_backend" in box.read("cancel.log") and "application_name = 'fbx-journal-dump-" in box.read("cancel.log"),
         "at the end the host side cancels any session of the copy that is left")
    need("x" * 40 not in r.stdout + r.stderr and "clock_sample" not in r.stdout + r.stderr, "no row is printed")


def the_rate_limit_holds(box):
    rows = make_rows(1500, pad=200)
    box.reset(rows)
    rate = 256 * 1024
    r = box.run("--out", str(box.out / "j.copy.gz"), "--rate", "256K", "--apply")
    need(r.returncode == 0, f"the slow dump ends 0: {r.stderr[-400:]}")
    need(r.elapsed >= len(rows) / rate, f"{len(rows)} bytes at 256K take at least {len(rows) / rate:.2f} s, took {r.elapsed:.2f} s")


def the_health_route_stops_it(box):
    box.reset(make_rows(400), answers=[200, 503, 503, 503, 503])
    r = box.run("--out", str(box.out / "j.copy.gz"), "--rate", "64M", "--apply", delay=0.1)
    need(r.returncode != 0 and "health route" in r.stderr and "503" in r.stderr and "stopped at once" in r.stderr,
         f"a health route that stops answering stops the dump and says so: {r.returncode} {r.stderr[-600:]}")
    need(r.elapsed < 35, f"it stops at the first poll after the route fails (every {jd.HEALTH_EVERY_S} s), not at the end of the rows: {r.elapsed:.1f} s")
    need(box.left() == [], f"no partial file is left: {box.left()}")
    need("pg_cancel_backend" in box.read("cancel.log"), "the host side cancels the copy's session when the stream is cut")


def the_writer_is_never_held_up(box):
    box.reset(make_rows(400), files=["blocked"])
    r = box.run("--out", str(box.out / "j.copy.gz"), "--rate", "64M", "--apply", delay=0.05)
    need(r.returncode != 0 and "a lock request waited behind the copy" in r.stderr and "did not finish" in r.stderr,
         f"a lock request queued behind the copy cancels it at once and the dump refuses: {r.stderr[-600:]}")
    need(box.left() == [], f"no partial file is left: {box.left()}")
    watch = box.read("watch.log")
    need("pg_blocking_pids" in watch and "application_name = 'fbx-journal-dump-" in watch, "the watcher looks for any lock waiter the copy blocks, once a second")


def the_stream_is_checked(box):
    box.reset(make_rows(50, break_at=20))
    r = box.run("--out", str(box.out / "j.copy.gz"), "--rate", "64M", "--apply")
    need(r.returncode != 0 and "the chain breaks at row 20" in r.stderr and box.left() == [], f"a broken chain in the stream is refused: {r.stderr[-400:]}")
    box.reset(make_rows(10), files=["renice-fails"])
    r = box.run("--out", str(box.out / "j.copy.gz"), "--rate", "64M", "--apply")
    need(r.returncode != 0 and "no FBX-DUMP-BEGIN" in r.stderr and box.left() == [], f"a copy that could not lower its priority never starts: {r.stderr[-400:]}")
    for header, words in ((b"FBX-DUMP-BEGIN\t1\t1\tab\tread committed\ton\t2s\t0\tt\n", "repeatable read"),
                          (b"FBX-DUMP-BEGIN\t1\t1\tab\trepeatable read\toff\t2s\t0\tt\n", "read only"),
                          (b"FBX-DUMP-BEGIN\t1\t1\tab\trepeatable read\ton\t0\t0\tt\n", "lock_timeout")):
        with tempfile.TemporaryDirectory() as t:
            try:
                jd.receive_rows(str(Path(t) / "c"), str(Path(t) / "f"), 1 << 20, "http://127.0.0.1:9/v1/live", io.BytesIO(header + b"FBX-DUMP-END\n"))
                ok = False
            except jd.Refused as e:
                ok = words in str(e)
        need(ok, f"a copy whose transaction is not {words} is refused")


def the_host_side_writes_nothing():
    text = SCRIPT.read_text()
    start, end = text.index("\ndump_setup() {"), text.index("\nleave() {")
    host = text[start:end]
    need("mktemp" not in host and "tee " not in host and " cp " not in host and " mv " not in host and "<<" not in host,
         "the host side makes no temporary file, no here-document and copies nothing")
    redirects = re.findall(r"(?:^|\s)(?:[12]?>{1,2}|&>)\s*([/&$][^\s;)]*)", host, re.M)
    need(all(t in ("/dev/null", "&1", "&2") for t in redirects), f"the host side redirects only to /dev/null or stderr: {redirects}")
    need(re.search(r"journal-dump-rows\)\n.*\n\s+journal_dump_rows \"\$2\" </dev/null\n\s+exit ;;", text) is not None
         and text.index("journal-dump-rows)") < text.index("here_on_host \"$@\" </dev/null"),
         "the host runs the dump before here_on_host, which makes a temporary directory")
    backup = BACKUP.read_text()
    need('journal_copy "$copy_from" "$head"' in backup
         and "COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > $2 AND seq <= $3 ORDER BY seq) TO STDOUT" in ROLLOUT_JOURNAL.read_text()
         and "COPY (SELECT seq, generation, line, hash, epoch FROM journal WHERE seq > 0 ORDER BY seq) TO STDOUT;" in text,
         "the dump and the chunked host backup keep the same COPY column order")


def the_wiring():
    ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
    need("python3 -I check/pilot_journal_dump_selftest.py" in ci, "CI runs this self-test")
    classes = (HERE / "ci_classes.toml").read_text()
    need('"check/pilot_journal_dump_selftest.py" = "journal-dump"' in classes and '"check/journal_dump.py" = "journal-dump"' in classes
         and '"deploy/aws/pilot-ops.sh" = "journal-dump"' in classes, "the dump's files have a CI class that runs this test and the rehearsal")
    runbook = (ROOT / "docs" / "pilot-runbook.md").read_text()
    need("pilot-ops.sh journal-dump --out" in runbook and "--dump" in runbook, "the runbook gives the dump and the rehearsal's --dump")


def main():
    for tool in ("bash", "python3", "pkill", "gzip"):
        if shutil.which(tool) is None:
            sys.exit(f"FAIL: {tool} is required")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Health)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as t:
            box = Box(Path(t), server.server_address[1])
            for case in (the_dry_run_changes_nothing, the_refusals, the_dump_arrives_whole, the_rate_limit_holds, the_health_route_stops_it,
                         the_writer_is_never_held_up, the_stream_is_checked):
                case(box)
        the_host_side_writes_nothing()
        the_wiring()
    finally:
        server.shutdown()
    if FAILS:
        sys.exit(f"FAIL: {len(FAILS)} of {CASES[0]} journal dump cases")
    print(f"PASS: pilot-ops.sh journal-dump is a dry run by default; with --apply it copies the journal in one repeatable-read, read-only transaction "
          f"with lock_timeout 2s, writes nothing on the host, holds its rate, stops when the health route fails or a lock waits behind it, "
          f"and leaves the host backup's copy format with a checked manifest ({CASES[0]} cases)")


if __name__ == "__main__":
    main()
