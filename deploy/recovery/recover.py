import fcntl
import hashlib
import json
import os
import re
import shlex
import subprocess
import sys
import tarfile
import time
from datetime import datetime, timezone
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import owners
import stoplines
from stoplines import StopLine, stop_unless

USAGE = ("usage: recover.sh <recovery id> run [newest | <UTC time, YYYY-MM-DD HH:MM:SS+00> [<repo time>]]"
         " | retry <step> <what was done> | status")
STEPS = ["R4.restore_database", "R5.postgres", "R6.catch_up", "R7.verify", "R8.keys_and_sessions", "R8.prove_owners"]
PROMOTE_MAX_S = 600
MARKER = "/var/lib/fbx/recovery-pending"
IMDS = "http://169.254.169.254/latest"
TIME = re.compile(r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\+00")


class Refused(Exception):
    pass


def utc():
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def required(name):
    value = os.environ.get(name, "")
    if not value:
        raise Refused(f"{name} must be set (FBX_COMPOSE as in runbook R4)")
    return value


class Recovery:
    def __init__(self, rid):
        if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", rid):
            raise Refused("the recovery id is lower-case letters, digits and dashes, at most 40")
        self.rid = rid
        self.dir = Path(os.environ.get("FBX_RECOVERY_DIR", "/opt/fbx/recovery")) / rid
        self.record = self.dir / "steps.jsonl"
        self.transcript = None
        self.lock = None

    def take_lock(self):
        self.dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.lock = open(self.dir / "lock", "a")
        try:
            fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as e:
            raise Refused(f"another recover.sh holds {self.dir / 'lock'}; one run at a time") from e

    def lines(self):
        if not self.record.exists():
            return []
        out = []
        for line in self.record.read_text().splitlines():
            if not line.strip():
                continue
            try:
                out.append(json.loads(line))
            except ValueError:
                out.append({"event": "torn", "text": line})
        return out

    def torn(self):
        return any(l.get("event") == "torn" for l in self.lines())

    def note(self, **fields):
        self.dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        fresh = not self.record.exists()
        with open(self.record, "a+b") as f:
            f.seek(0, os.SEEK_END)
            if f.tell() > 0:
                f.seek(-1, os.SEEK_END)
                if f.read(1) != b"\n":
                    f.write(b"\n")
            f.write((json.dumps({"recovery": self.rid, "time": utc(), **fields}, sort_keys=True) + "\n").encode())
            f.flush()
            os.fsync(f.fileno())
        if fresh:
            d = os.open(self.dir, os.O_RDONLY)
            try:
                os.fsync(d)
            finally:
                os.close(d)

    def states(self):
        state = {}
        for l in self.lines():
            if l.get("event") == "torn":
                current = next((s for s in STEPS if (state.get(s) or {}).get("event") != "pass"), None)
                if current:
                    state[current] = {"event": "torn", "time": "unknown", "why": "a line of the record was cut off"}
            elif l.get("step") in STEPS and l.get("event") in ("begin", "pass", "stop", "retry"):
                state[l["step"]] = l
        return state

    def last(self, step):
        return self.states().get(step)

    def value(self, step, key):
        found = [l for l in self.lines() if l.get("step") == step and l.get("event") == "pass" and key in l]
        if not found:
            raise StopLine(f"{step} recorded no {key}")
        return found[-1][key]

    def inputs(self):
        found = [l for l in self.lines() if l.get("event") == "inputs"]
        return found[0] if found else None

    def say(self, text):
        if self.transcript:
            with open(self.transcript, "a") as f:
                f.write(text if text.endswith("\n") else text + "\n")

    def run(self, args, timeout=1800, env=None):
        self.say(f"$ {shlex.join(str(a) for a in args)}")
        r = subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=timeout, check=False,
                           env={**os.environ, **(env or {})}, stdin=subprocess.DEVNULL)
        self.say(f"exit {r.returncode}\n{r.stdout}{('stderr: ' + r.stderr) if r.stderr else ''}")
        return r


def compose_args():
    return ["docker", "compose", *shlex.split(required("FBX_COMPOSE"))]


def last_json(text):
    lines = [l for l in text.strip().splitlines() if l.strip().startswith("{")]
    try:
        return json.loads(lines[-1]) if lines else {}
    except ValueError:
        return {}


def psql(rec, database, statement):
    return rec.run([*compose_args(), "exec", "-T", "postgres", "psql", "-X", "-At", "-F", " ", "-v", "ON_ERROR_STOP=1", "-U", "postgres",
                    "-d", database, "-c", statement])


def exchange(rec, *args, timeout=1800):
    return rec.run([*compose_args(), "run", "--rm", "--no-deps", "-T", "exchange", *args], timeout=timeout)


def promote_bound():
    raw = os.environ.get("FBX_RECOVERY_PROMOTE_S", str(PROMOTE_MAX_S))
    if not re.fullmatch(r"[1-9][0-9]*", raw) or int(raw) > PROMOTE_MAX_S:
        raise Refused(f"FBX_RECOVERY_PROMOTE_S is {raw!r}: a whole number of seconds from 1 to the runbook's {PROMOTE_MAX_S}")
    return int(raw)


def project():
    config = subprocess.run([*compose_args(), "config", "--format", "json"], capture_output=True, text=True, check=False, timeout=300)
    if config.returncode != 0:
        raise Refused(f"docker compose config failed: {config.stderr[-300:]}")
    return json.loads(config.stdout)


def volume_created(name):
    r = subprocess.run(["docker", "volume", "inspect", "-f", "{{.CreatedAt}}", name], capture_output=True, text=True, check=False, timeout=60)
    return r.stdout.strip() if r.returncode == 0 else None


def instance_id():
    token = subprocess.run(["curl", "-sS", "--fail", "--max-time", "2", "-X", "PUT", "-H", "X-aws-ec2-metadata-token-ttl-seconds: 60", f"{IMDS}/api/token"],
                           capture_output=True, text=True, check=False, timeout=10)
    if token.returncode != 0 or not token.stdout.strip():
        raise Refused(f"the instance metadata service gave no token: {token.stderr.strip()[-200:]}")
    got = subprocess.run(["curl", "-sS", "--fail", "--max-time", "2", "-H", f"X-aws-ec2-metadata-token: {token.stdout.strip()}", f"{IMDS}/meta-data/instance-id"],
                         capture_output=True, text=True, check=False, timeout=10)
    if got.returncode != 0 or not re.fullmatch(r"i-[0-9a-f]{8,17}", got.stdout.strip()):
        raise Refused(f"the instance metadata service did not name this instance: {got.stderr.strip()[-200:]}")
    return got.stdout.strip()


def r2_record(rec):
    path = rec.dir / "r2.json"
    if not path.is_file():
        raise Refused(f"{path} is missing: R2 (new-host.sh) writes it on the new host; without it this is not shown to be recovery {rec.rid}'s host")
    r2 = json.loads(path.read_text())
    if r2.get("format") != "fbx-recovery-r2-1" or r2.get("recovery") != rec.rid:
        raise Refused(f"{path} belongs to recovery {r2.get('recovery')!r}, not {rec.rid}")
    return r2


def preflight(rec):
    required("FBX_COMPOSE")
    promote_bound()
    r2 = r2_record(rec)
    here = instance_id()
    if here != r2.get("new_instance"):
        raise Refused(f"this is instance {here}, not {r2.get('new_instance')}, the host R2 made for recovery {rec.rid}")
    secrets = Path(os.environ.get("FBX_SECRETS_DIR", "/opt/fbx/state/secrets"))
    missing = [n for n in ("master_key", "kratos.env", "pgbackrest.env") if not (secrets / n).is_file()]
    if missing:
        raise Refused(f"{secrets} has no {', '.join(missing)}: run R3 (unseal-secrets.sh) first")
    config = project()
    name = config.get("name")
    oneoff = subprocess.run(["docker", "ps", "-q", "--filter", f"label=com.docker.compose.project={name}", "--filter", "label=com.docker.compose.oneoff=True"],
                            capture_output=True, text=True, check=False, timeout=60)
    if oneoff.returncode != 0 or oneoff.stdout.strip():
        raise Refused(f"a one-off container of an earlier attempt still runs ({oneoff.stdout.split()}); stop it and record what it did before going on")
    image = (config.get("services", {}).get("exchange") or {}).get("image")
    if not image:
        raise Refused("the stack has no exchange image")
    created = subprocess.run(["docker", "create", image], capture_output=True, text=True, check=False, timeout=900)
    if created.returncode != 0 or not created.stdout.strip():
        raise Refused(f"docker create {image} failed: {created.stderr[-300:]}")
    container = created.stdout.strip().splitlines()[-1]
    try:
        export = subprocess.Popen(["docker", "export", container], stdout=subprocess.PIPE)
        with tarfile.open(fileobj=export.stdout, mode="r|") as listing:
            names = [m.name for m in listing]
        if export.wait(timeout=900) != 0:
            raise Refused(f"docker export of {image} failed")
    finally:
        subprocess.run(["docker", "rm", container], capture_output=True, check=False, timeout=300)
    try:
        stoplines.no_fixture(HERE, image, names)
    except StopLine as e:
        raise Refused(str(e)) from e
    rec.note(event="preflight", instance=here, image=image, image_files=len(names))
    return {"r2": r2, "volume": f"{name}_postgres"}


def same_volume(rec, ctx):
    created = volume_created(ctx["volume"])
    stop_unless(created == rec.value("R4.restore_database", "volume_created"),
                f"the database volume {ctx['volume']} was created at {created}, not at {rec.value('R4.restore_database', 'volume_created')} when R4 restored it")


def r4(rec, inputs, ctx):
    existing = volume_created(ctx["volume"])
    stop_unless(existing is None, f"R4: the volume {ctx['volume']} exists (created {existing}); R4 restores only into a new, empty volume and never removes one. "
                                  f"Keep `docker volume inspect {ctx['volume']}` in the evidence; the owner decides whether it is removed before a retry, "
                                  f"or the recovery starts again from R2 on a fresh host")
    args = [HERE / "restore-database.sh", inputs["target"]] + ([inputs["repo_time"]] if inputs["repo_time"] else [])
    r = rec.run(args, timeout=7200)
    stoplines.restored(r.returncode, r.stdout + r.stderr)
    marked = rec.run([*compose_args(), "run", "--rm", "--no-deps", "-T", "--entrypoint", "/bin/sh", "exchange", "-ec", f"test -f {MARKER}"])
    stop_unless(marked.returncode == 0, f"R4: the restored stack's data volume holds no {MARKER}")
    created = volume_created(ctx["volume"])
    stop_unless(created is not None, f"R4: no volume {ctx['volume']} after the restore")
    return {"volume_created": created}


def r5(rec, inputs, ctx):
    same_volume(rec, ctx)
    deadline = time.monotonic() + promote_bound()

    def left(what):
        remaining = deadline - time.monotonic()
        stop_unless(remaining > 0, f"R5: the {promote_bound()} s bound ran out before {what}")
        return remaining

    up = rec.run([*compose_args(), "up", "-d", "--wait", "postgres"], timeout=left("PostgreSQL started"))
    stop_unless(up.returncode == 0, f"R5: PostgreSQL did not start (exit {up.returncode})")
    while True:
        state = rec.run([*compose_args(), "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-c", "SELECT pg_is_in_recovery()"],
                        timeout=left("PostgreSQL left recovery"))
        in_recovery = state.stdout.strip()
        if in_recovery == "f":
            break
        time.sleep(min(2.0, left("PostgreSQL left recovery")))
    held = rec.run([*compose_args(), "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-d", "journal", "-c",
                    "SELECT max(seq) FROM journal"], timeout=left("the cut was read"))
    left("R5 ended")
    stoplines.promoted(in_recovery, held.returncode, held.stdout.strip())
    return {"cut": int(held.stdout.strip())}


def r6(rec, inputs, ctx):
    same_volume(rec, ctx)
    install = rec.run([*compose_args(), "run", "--rm", "install"])
    stop_unless(install.returncode == 0, f"R6: install failed (exit {install.returncode})")
    first = exchange(rec, "restore", "check", timeout=3600)
    said = last_json(first.stdout)
    stop_unless((first.returncode, said.get("state")) in ((0, "level"), (3, "behind")),
                f"R6: the first check is exit {first.returncode} {said.get('state')}, not level (0) or behind (3); exit 4 is a database ahead of the archive: keep the stack stopped and investigate")
    caught = exchange(rec, "restore", "catch-up", timeout=7200)
    after = last_json(caught.stdout)
    stop_unless(after.get("state") == "level", f"R6: catch-up ended {after.get('state')} (exit {caught.returncode}), not level")
    again = exchange(rec, "restore", "check", timeout=3600)
    final = last_json(again.stdout)
    h_archive = final.get("head") if again.returncode == 0 and final.get("state") == "level" else None
    stoplines.level(caught.returncode, after.get("head"), h_archive)
    return {"h_archive": h_archive, "appended": len(after.get("added") or [])}


def r7(rec, inputs, ctx):
    same_volume(rec, ctx)
    h_archive = rec.value("R6.catch_up", "h_archive")
    r = exchange(rec, "restore", "verify", timeout=3600)
    result = last_json(r.stdout)
    stoplines.verified(r.returncode, result, h_archive)
    return {key: result.get(key) for key in ("checkpoint", "head", "records", "segments", "limit")}


def r8_keys(rec, inputs, ctx):
    same_volume(rec, ctx)
    suspended = exchange(rec, "restore", "suspend-keys", timeout=600)
    said = last_json(suspended.stdout) if suspended.returncode == 0 else {}
    stoplines.keys_and_sessions(suspended.returncode, said, 0, "0")
    before = psql(rec, "kratos", "SELECT count(*) FROM sessions")
    stop_unless(before.returncode == 0 and before.stdout.strip().isdigit(), "R8: the sessions could not be counted before they are ended")
    ended = psql(rec, "kratos", "TRUNCATE sessions CASCADE; SELECT count(*) FROM sessions")
    left = ended.stdout.strip().splitlines()[-1] if ended.stdout.strip() else None
    stoplines.keys_and_sessions(suspended.returncode, said, ended.returncode, left)
    return {"suspended": said.get("suspended"), "sessions_before": int(before.stdout.strip()), "sessions_left": int(left)}


def r8_owners(rec, inputs, ctx):
    same_volume(rec, ctx)
    cut = rec.value("R5.postgres", "cut")
    proof = rec.run([HERE / "prove-accounts.sh", "--cut", str(cut)], timeout=1800)
    print(proof.stdout, end="")
    stoplines.owners_proved(proof.returncode, proof.stdout)
    r2 = ctx["r2"]
    lists = r2.get("owners") or []
    launch = psql(rec, "journal", "SELECT encode(hash, 'hex') FROM journal WHERE seq = 1")
    journal = launch.stdout.strip()
    stop_unless(launch.returncode == 0 and re.fullmatch(r"[0-9a-f]{64}", journal), "R8: the restored journal's launch could not be read")
    opened_rows = psql(rec, "journal", "SELECT line::jsonb->>'account', min(seq) FROM journal WHERE line::jsonb->>'kind' = 'account_opened' GROUP BY 1")
    stop_unless(opened_rows.returncode == 0, "R8: the journal's account openings could not be read")
    opened = {}
    for row in opened_rows.stdout.splitlines():
        parts = row.split()
        if len(parts) == 2 and parts[1].isdigit():
            opened[parts[0]] = int(parts[1])
    texts = []
    for item in lists:
        path = rec.dir / item["file"]
        stop_unless(path.is_file() and path.resolve().is_relative_to(rec.dir.resolve()), f"R8: the owners list {item['file']} R2 copied is missing")
        texts.append((item["file"], path.read_bytes().decode(), item["sha256"]))
    if texts:
        lines, problems = owners.compare(texts, r2["old_host"], proof.stdout, opened, journal)
    else:
        lines, problems = [], [f"{owners.NO_LIST} {journal} (R1 found no list)"]
    for line in lines:
        print(line)
        rec.say(line)
    waiver = r2.get("owners_waiver") or {}
    if len(problems) == 1 and problems[0].startswith(owners.NO_LIST):
        stop_unless(waiver.get("statement") and len(waiver.get("principals") or []) == 2,
                    f"R8: {problems[0]}. The owner's path: two signed no-owners-list approvals (verify-approvals.sh {rec.rid} no-owners-list --steps <this steps.jsonl>), "
                    f"given to new-host.sh {rec.rid} waive-owners, then retry R8.prove_owners")
        expected = waiver_lines(rec, r2, journal, bool(lists))
        stop_unless(waiver["statement"] in expected,
                    f"R8: the owners waiver in r2.json is not the line this recovery's evidence rebuilds ({waiver['statement']!r}; this recovery's: {expected}): "
                    f"it was approved for another stop or another recovery")
        line = f"PASS owners: no list of the recovered journal; waived by {waiver['principals'][0]} and {waiver['principals'][1]} ({waiver['statement']})"
        print(line)
        rec.say(line)
        return {"accounts": len(re.findall(r"^account ", proof.stdout, re.M)), "owners_lists": len(lists), "owners_waived": True, "journal": journal}
    stop_unless(not problems, "R8: " + "; ".join(problems))
    return {"accounts": len(re.findall(r"^account ", proof.stdout, re.M)), "lost_owners": re.findall(r"^lost-owner (\S+) ", proof.stdout, re.M),
            "owners_lists": len(lists), "journal": journal}


def waiver_lines(rec, r2, journal, had_lists):
    lines = []
    common = f"fbx-recovery-approval-1 recovery={rec.rid} gate=no-owners-list old={r2['old_instance']}"
    if not had_lists and r2.get("owners_evidence"):
        lines.append(f"{common} new=- commit={r2['commit']} head=- evidence={r2['owners_evidence']}")
    raw = rec.record.read_bytes().splitlines(keepends=True)
    stops = []
    for n, line in enumerate(raw):
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("step") == "R8.prove_owners" and event.get("event") == "stop":
            stops.append((n, event))
    if stops:
        n, event = stops[-1]
        if str(event.get("why", "")).startswith(f"R8: {owners.NO_LIST} {journal} "):
            evidence = hashlib.sha256(b"".join(raw[:n + 1])).hexdigest()
            lines.append(f"{common} new={r2['new_instance']} commit={r2['commit']} head={rec.value('R6.catch_up', 'h_archive')} evidence={evidence}")
    return lines


FUNCTIONS = dict(zip(STEPS, (r4, r5, r6, r7, r8_keys, r8_owners)))


def run(rec, inputs, ctx, retrying=None):
    for step in STEPS:
        last = rec.last(step)
        event = last and last["event"]
        if event == "pass":
            print(f"{step} passed at {last['time']}; not run again")
            continue
        if step != retrying:
            if event == "stop":
                raise Refused(f"{step} stopped at {last['time']}: {last.get('why')}. Keep everything; when the cause is found and fixed, "
                              f"run: recover.sh {rec.rid} retry {step} '<what was done>'")
            if event == "torn":
                raise Refused(f"the record {rec.record} ends in a line that was cut off while {step} was running; find out what {step} did, then run: "
                              f"recover.sh {rec.rid} retry {step} '<what was done>'")
            if event in ("begin", "retry"):
                raise Refused(f"{step} began at {last['time']} and never ended. Find out what it did, then run: "
                              f"recover.sh {rec.rid} retry {step} '<what was done>'")
        retrying = None
        rec.transcript = rec.dir / f"{step}.txt"
        rec.say(f"== {step} {utc()}")
        rec.note(step=step, event="begin")
        try:
            fields = FUNCTIONS[step](rec, inputs, ctx) or {}
        except subprocess.TimeoutExpired as e:
            why = f"{step}: {e}; the container it started may still run: check docker ps before a retry"
            rec.note(step=step, event="stop", why=why, sha256=hashlib.sha256(rec.transcript.read_bytes()).hexdigest())
            raise SystemExit(f"STOP {why}\nKeep everything and tell the owner; the evidence is in {rec.transcript}")
        except StopLine as e:
            rec.note(step=step, event="stop", why=str(e), sha256=hashlib.sha256(rec.transcript.read_bytes()).hexdigest())
            raise SystemExit(f"STOP {step}: {e}\nKeep everything and tell the owner; the evidence is in {rec.transcript}")
        rec.note(step=step, event="pass", sha256=hashlib.sha256(rec.transcript.read_bytes()).hexdigest(), **fields)
        print(f"PASS {step} {json.dumps(fields, sort_keys=True)}")
    print(f"PASS R4-R8: cut {rec.value('R5.postgres', 'cut')}, H_archive {rec.value('R6.catch_up', 'h_archive')}; "
          f"the evidence is in {rec.dir}. Next: R9, after both operators sign the statement verify-approvals.sh r9-signoff prints")


def main():
    args = sys.argv[1:]
    if len(args) < 2:
        sys.exit(USAGE)
    rec = Recovery(args[0])
    action = args[1]
    if action == "status":
        for step in STEPS:
            last = rec.last(step)
            print(f"{step} {last['event'] + ' ' + last['time'] if last else 'not run'}{(': ' + last['why']) if last and last.get('why') else ''}")
        if rec.torn():
            print(f"the record {rec.record} holds a line that was cut off; it is kept as written")
        return
    if action == "run" and 2 <= len(args) <= 4:
        inputs = {"target": args[2] if len(args) > 2 else "newest", "repo_time": args[3] if len(args) > 3 else ""}
        if inputs["target"] != "newest" and not TIME.fullmatch(inputs["target"]):
            raise Refused(f"the restore target {inputs['target']!r} is newest or YYYY-MM-DD HH:MM:SS+00")
        if inputs["repo_time"] and not TIME.fullmatch(inputs["repo_time"]):
            raise Refused(f"the repository time {inputs['repo_time']!r} is YYYY-MM-DD HH:MM:SS+00")
        rec.take_lock()
        first = rec.inputs()
        if first and {k: first.get(k) for k in inputs} != inputs:
            raise Refused(f"recovery {rec.rid} began with the inputs {[first.get(k) for k in inputs]}, not {list(inputs.values())}")
        ctx = preflight(rec)
        if not first:
            rec.note(event="inputs", **inputs)
        run(rec, inputs, ctx)
        return
    if action == "retry" and len(args) == 4:
        step, what = args[2], args[3]
        if step not in STEPS:
            raise Refused(f"{step} is not one of {STEPS}")
        rec.take_lock()
        first = rec.inputs()
        if not first:
            raise Refused(f"recovery {rec.rid} has not run; start it with run")
        for earlier in STEPS[:STEPS.index(step)]:
            if (rec.last(earlier) or {}).get("event") != "pass":
                raise Refused(f"{earlier} has not passed, so {step} cannot run")
        last = rec.last(step)
        if not last or last["event"] == "pass":
            raise Refused(f"{step} has {'passed' if last else 'not run'}; only a step that stopped or never ended is retried")
        if not what.strip():
            raise Refused("say what was done before the retry")
        ctx = preflight(rec)
        rec.note(step=step, event="retry", note=what)
        run(rec, {k: first[k] for k in ("target", "repo_time")}, ctx, retrying=step)
        return
    sys.exit(USAGE)


if __name__ == "__main__":
    try:
        main()
    except (Refused, ValueError) as e:
        sys.exit(f"FAIL: {e}")
