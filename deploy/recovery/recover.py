import hashlib
import json
import os
import re
import shlex
import subprocess
import sys
import tarfile
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import owners
import stoplines
from stoplines import StopLine, stop_unless

USAGE = ("usage: recover.sh <recovery id> run <owners list key> [newest | <UTC time, YYYY-MM-DD HH:MM:SS+00> [<repo time>]]"
         " | retry <step> <what was done> | status")
STEPS = ["R4.restore_database", "R5.postgres", "R6.catch_up", "R7.verify", "R8.keys_and_sessions", "R8.prove_owners"]
PROMOTE_MAX_S = 600
MARKER = "/var/lib/fbx/recovery-pending"
CLI = os.environ.get("FBX_AWS_CLI_IMAGE", "public.ecr.aws/aws-cli/aws-cli:2.22.0")


class Refused(Exception):
    pass


def utc():
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def required(name):
    value = os.environ.get(name, "")
    if not value:
        raise Refused(f"{name} must be set (cd /opt/fbx/deploy && set -a && . /opt/fbx/host.env && set +a, and FBX_COMPOSE as in runbook R4)")
    return value


class Recovery:
    def __init__(self, rid):
        if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,39}", rid):
            raise Refused("the recovery id is lower-case letters, digits and dashes, at most 40")
        self.rid = rid
        self.dir = Path(os.environ.get("FBX_RECOVERY_DIR", "/opt/fbx/recovery")) / rid
        self.record = self.dir / "steps.jsonl"
        self.transcript = None

    def lines(self):
        return [json.loads(l) for l in self.record.read_text().splitlines() if l.strip()] if self.record.exists() else []

    def note(self, **fields):
        self.dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        with open(self.record, "a") as f:
            f.write(json.dumps({"recovery": self.rid, "time": utc(), **fields}, sort_keys=True) + "\n")

    def last(self, step):
        found = [l for l in self.lines() if l.get("step") == step and l.get("event") in ("begin", "pass", "stop", "retry")]
        return found[-1] if found else None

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
    return rec.run([*compose_args(), "exec", "-T", "postgres", "psql", "-X", "-At", "-v", "ON_ERROR_STOP=1", "-U", "postgres",
                    "-d", database, "-c", statement])


def exchange(rec, *args, timeout=1800):
    return rec.run([*compose_args(), "run", "--rm", "--no-deps", "-T", "exchange", *args], timeout=timeout)


def promote_bound():
    raw = os.environ.get("FBX_RECOVERY_PROMOTE_S", str(PROMOTE_MAX_S))
    if not re.fullmatch(r"[1-9][0-9]*", raw) or int(raw) > PROMOTE_MAX_S:
        raise Refused(f"FBX_RECOVERY_PROMOTE_S is {raw!r}: a whole number of seconds from 1 to the runbook's {PROMOTE_MAX_S}")
    return int(raw)


def preflight(rec):
    required("FBX_COMPOSE")
    required("FBX_DATABASE_BACKUP_BUCKET")
    required("FBX_DATABASE_BACKUP_REGION")
    promote_bound()
    secrets = Path(os.environ.get("FBX_SECRETS_DIR", "/opt/fbx/state/secrets"))
    missing = [n for n in ("master_key", "kratos.env", "pgbackrest.env") if not (secrets / n).is_file()]
    if missing:
        raise Refused(f"{secrets} has no {', '.join(missing)}: run R3 (unseal-secrets.sh) first")
    config = subprocess.run([*compose_args(), "config", "--format", "json"], capture_output=True, text=True, check=False, timeout=300)
    if config.returncode != 0:
        raise Refused(f"docker compose config failed: {config.stderr[-300:]}")
    image = (json.loads(config.stdout).get("services", {}).get("exchange") or {}).get("image")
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
    rec.note(event="preflight", image=image, image_files=len(names))
    return image


def r4(rec, inputs):
    rec.run(["docker", "volume", "ls", "-q"])
    args = [HERE / "restore-database.sh", inputs["target"]] + ([inputs["repo_time"]] if inputs["repo_time"] else [])
    r = rec.run(args, timeout=7200)
    stoplines.restored(r.returncode, r.stdout + r.stderr)
    marked = rec.run([*compose_args(), "run", "--rm", "--no-deps", "-T", "--entrypoint", "/bin/sh", "exchange", "-ec", f"test -f {MARKER}"])
    stop_unless(marked.returncode == 0, f"R4: the restored stack's data volume holds no {MARKER}")
    return {}


def r5(rec, inputs):
    up = rec.run([*compose_args(), "up", "-d", "--wait", "postgres"])
    stop_unless(up.returncode == 0, f"R5: PostgreSQL did not start (exit {up.returncode})")
    deadline = time.monotonic() + promote_bound()
    while True:
        state = rec.run([*compose_args(), "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-c", "SELECT pg_is_in_recovery()"])
        in_recovery = state.stdout.strip()
        left = deadline - time.monotonic()
        if in_recovery == "f" or left <= 0:
            break
        time.sleep(min(2.0, left))
    held = rec.run([*compose_args(), "exec", "-T", "postgres", "psql", "-X", "-At", "-U", "postgres", "-d", "journal", "-c",
                    "SELECT max(seq) FROM journal"])
    stoplines.promoted(in_recovery, held.returncode, held.stdout.strip())
    return {"cut": int(held.stdout.strip())}


def r6(rec, inputs):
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


def r7(rec, inputs):
    h_archive = rec.value("R6.catch_up", "h_archive")
    r = exchange(rec, "restore", "verify", timeout=3600)
    result = last_json(r.stdout)
    stoplines.verified(r.returncode, result, h_archive)
    return {key: result.get(key) for key in ("checkpoint", "head", "records", "segments", "limit")}


def r8_keys(rec, inputs):
    suspended = exchange(rec, "restore", "suspend-keys", timeout=600)
    said = last_json(suspended.stdout) if suspended.returncode == 0 else {}
    before = psql(rec, "kratos", "SELECT count(*) FROM sessions")
    stop_unless(before.returncode == 0 and before.stdout.strip().isdigit(), "R8: the sessions could not be counted before they are ended")
    ended = psql(rec, "kratos", "TRUNCATE sessions CASCADE; SELECT count(*) FROM sessions")
    left = ended.stdout.strip().splitlines()[-1] if ended.stdout.strip() else None
    stoplines.keys_and_sessions(suspended.returncode, said, ended.returncode, left)
    return {"suspended": said.get("suspended"), "sessions_before": int(before.stdout.strip()), "sessions_left": int(left)}


def r8_owners(rec, inputs):
    cut = rec.value("R5.postgres", "cut")
    proof = rec.run([HERE / "prove-accounts.sh", "--cut", str(cut)], timeout=1800)
    lost = re.findall(r"^lost-owner (\S+) ", proof.stdout, re.M)
    print(proof.stdout, end="")
    stoplines.owners_proved(proof.returncode, proof.stdout, lost)
    key = inputs["owners"]
    with tempfile.TemporaryDirectory() as work:
        os.chmod(work, 0o755)
        endpoint = ["--endpoint-url", os.environ["FBX_S3_ENDPOINT"]] if os.environ.get("FBX_S3_ENDPOINT") else []
        ca = ["-v", f"{os.environ['FBX_S3_CA']}:{os.environ['FBX_S3_CA']}:ro"] if os.environ.get("FBX_S3_CA") else []
        got = rec.run(["docker", "run", "--rm", "--network", "host", "-u", f"{os.getuid()}:{os.getgid()}", "-v", f"{work}:/w",
                       "-e", "AWS_ACCESS_KEY_ID", "-e", "AWS_SECRET_ACCESS_KEY", "-e", "AWS_SESSION_TOKEN", "-e", "AWS_CA_BUNDLE",
                       "-e", f"AWS_REGION={required('FBX_DATABASE_BACKUP_REGION')}", *ca, CLI, *endpoint, "s3api", "get-object",
                       "--bucket", required("FBX_DATABASE_BACKUP_BUCKET"), "--key", key, "--checksum-mode", "ENABLED", "/w/owners.json"],
                      timeout=600)
        listed = Path(work) / "owners.json"
        stop_unless(got.returncode == 0 and listed.is_file(),
                    f"R8: the owners list kept before the disaster, {key}, could not be read: {got.stderr.strip()[-300:]}")
        text = listed.read_text()
    (rec.dir / "R8-owners-list.json").write_text(text)
    lines, problems = owners.compare(text, key, proof.stdout)
    for line in lines:
        print(line)
        rec.say(line)
    stop_unless(not problems, "R8: " + "; ".join(problems))
    return {"accounts": len(re.findall(r"^account ", proof.stdout, re.M)), "lost_owners": lost, "owners_list": key,
            "owners_list_sha256": hashlib.sha256(text.encode()).hexdigest()}


FUNCTIONS = dict(zip(STEPS, (r4, r5, r6, r7, r8_keys, r8_owners)))


def run(rec, inputs, retrying=None):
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
            if event in ("begin", "retry"):
                raise Refused(f"{step} began at {last['time']} and never ended. Find out what it did, then run: "
                              f"recover.sh {rec.rid} retry {step} '<what was done>'")
        retrying = None
        rec.transcript = rec.dir / f"{step}.txt"
        rec.say(f"== {step} {utc()}")
        rec.note(step=step, event="begin")
        try:
            fields = FUNCTIONS[step](rec, inputs) or {}
        except (StopLine, subprocess.TimeoutExpired) as e:
            rec.note(step=step, event="stop", why=str(e), sha256=hashlib.sha256(rec.transcript.read_bytes()).hexdigest())
            raise SystemExit(f"STOP {step}: {e}\nKeep everything and tell the owner; the evidence is in {rec.transcript}")
        rec.note(step=step, event="pass", sha256=hashlib.sha256(rec.transcript.read_bytes()).hexdigest(), **fields)
        print(f"PASS {step} {json.dumps(fields, sort_keys=True)}")
    print(f"PASS R4-R8: cut {rec.value('R5.postgres', 'cut')}, H_archive {rec.value('R6.catch_up', 'h_archive')}; "
          f"the evidence is in {rec.dir}. Next: R9, after both operators sign the evidence (verify-approvals.sh)")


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
        return
    if action == "run" and 3 <= len(args) <= 5:
        inputs = {"owners": args[2], "target": args[3] if len(args) > 3 else "newest", "repo_time": args[4] if len(args) > 4 else ""}
        owners.key_host(inputs["owners"])
        if inputs["target"] != "newest" and not re.fullmatch(r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\+00", inputs["target"]):
            raise Refused(f"the restore target {inputs['target']!r} is newest or YYYY-MM-DD HH:MM:SS+00")
        if inputs["repo_time"] and not re.fullmatch(r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\+00", inputs["repo_time"]):
            raise Refused(f"the repository time {inputs['repo_time']!r} is YYYY-MM-DD HH:MM:SS+00")
        first = rec.inputs()
        if first and {k: first.get(k) for k in inputs} != inputs:
            raise Refused(f"recovery {rec.rid} began with the inputs {[first.get(k) for k in inputs]}, not {list(inputs.values())}")
        preflight(rec)
        if not first:
            rec.note(event="inputs", **inputs)
        run(rec, inputs)
        return
    if action == "retry" and len(args) == 4:
        step, what = args[2], args[3]
        if step not in STEPS:
            raise Refused(f"{step} is not one of {STEPS}")
        first = rec.inputs()
        if not first:
            raise Refused(f"recovery {rec.rid} has not run; start it with run")
        last = rec.last(step)
        if not last or last["event"] == "pass":
            raise Refused(f"{step} has {'passed' if last else 'not run'}; only a step that stopped or never ended is retried")
        for earlier in STEPS[:STEPS.index(step)]:
            if (rec.last(earlier) or {}).get("event") != "pass":
                raise Refused(f"{earlier} has not passed, so {step} cannot run")
        if not what.strip():
            raise Refused("say what was done before the retry")
        preflight(rec)
        rec.note(step=step, event="retry", note=what)
        run(rec, {k: first[k] for k in ("owners", "target", "repo_time")}, retrying=step)
        return
    sys.exit(USAGE)


if __name__ == "__main__":
    try:
        main()
    except (Refused, ValueError) as e:
        sys.exit(f"FAIL: {e}")
