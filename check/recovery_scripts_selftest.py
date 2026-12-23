import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parent.parent
RECOVERY = ROOT / "deploy" / "recovery"
AWS_DIR = ROOT / "deploy" / "aws"
RUNBOOK = ROOT / "docs" / "pilot-runbook.md"
PLAN = ROOT / "specs" / "001zp-recovery-procedure.md"
ACCOUNT = "688090942172"
OLD = "i-0b91afa53bb1e7aa7"
NEW = "i-0c0ffee0c0ffee000"
AMI = "ami-0aa74bed6520568b7"
HOST = "ip-10-0-1-23"
SEAL = f"secrets/{HOST}-20261222T040000Z.tar.age"
BUCKET = "fbx-pilot-database-backup-688090942172-us-west-2-an"
FIXTURE = "fbx-recover" + "-at"
AWS_DATE = "Wed, 23 Dec 2026 01:00:00 GMT"
FENCE_TIME = "2026-12-23T01:00:00Z"
WRITES = ("stop-instances", "disassociate-iam-instance-profile", "put-role-policy", "create-snapshot")
ACCOUNTS = {
    "aa" * 16: "11111111-1111-4111-8111-111111111111",
    "bb" * 16: "22222222-2222-4222-8222-222222222222",
    "cc" * 16: "33333333-3333-4333-8333-333333333333",
}
LATE = "dd" * 16
LATE_IDENTITY = "44444444-4444-4444-8444-444444444444"
STEPS = ["R4.restore_database", "R5.postgres", "R6.catch_up", "R7.verify", "R8.keys_and_sessions", "R8.prove_owners"]

FAKE = r'''import hashlib
import io
import json
import os
import shutil
import sys
import tarfile
import time
from pathlib import Path

F = Path(os.environ["FAKE"])
name, args = sys.argv[1], sys.argv[2:]
with open(F / "log", "a") as log:
    log.write(f"{name} {' '.join(args)}" + (f" [AWS_REGION={os.environ.get('AWS_REGION', '')}]" if name == "aws" else "") + "\n")


def has(n):
    return (F / n).exists()


def read(n, d=""):
    p = F / n
    return p.read_text().strip() if p.exists() else d


def opt(flag):
    return args[args.index(flag) + 1] if flag in args and args.index(flag) + 1 < len(args) else None


def fail(msg, code=254):
    print(msg, file=sys.stderr)
    sys.exit(code)


def denied(code, op, msg):
    fail(f"An error occurred ({code}) when calling the {op} operation: {msg}")


def counter(n):
    c = int(read(n, "0")) + 1
    (F / n).write_text(str(c))
    return c


def instance(iid):
    tags = [{"Key": "Name", "Value": read("name")}]
    if iid == read("instance-id"):
        state = read("state")
        found = {"InstanceId": iid, "State": {"Name": state}, "ImageId": read("image"), "Tags": tags,
                 "LaunchTime": read("launch-time", "2026-11-01T00:00:00+00:00")}
        if state in ("terminated", "shutting-down"):
            found.update({"PrivateDnsName": "", "BlockDeviceMappings": []})
        else:
            found.update({"PrivateDnsName": f"{read('host')}.ec2.internal",
                          "IamInstanceProfile": {"Arn": f"arn:aws:iam::{read('account')}:instance-profile/{read('profile')}"},
                          "BlockDeviceMappings": [{"DeviceName": "/dev/xvda", "Ebs": {"VolumeId": "vol-0f49e2f92bc205a60"}}]})
        return found
    if iid == read("new-instance") and has("new-created"):
        return {"InstanceId": iid, "State": {"Name": "running"}, "ImageId": read("image"), "Tags": [{"Key": "Name", "Value": "fbx-pilot-exchange"}],
                "LaunchTime": read("new-launch", "2026-12-23T02:00:00+00:00"), "PrivateDnsName": "ip-10-0-1-99.ec2.internal",
                "IamInstanceProfile": {"Arn": f"arn:aws:iam::{read('account')}:instance-profile/{read('profile')}"},
                "BlockDeviceMappings": [{"DeviceName": "/dev/xvda", "Ebs": {"VolumeId": "vol-0new"}}]}
    return None


def store():
    d = F / "owners-store"
    d.mkdir(exist_ok=True)
    return sorted(d.iterdir())


def aws():
    op = " ".join(args[:2])
    if has(f"fail-{args[1]}"):
        denied("AccessDenied", args[1], "Access Denied")
    if op == "sts get-caller-identity":
        print(read("account"))
        return
    if args[0] == "ec2" and opt("--region") != "us-east-1":
        denied("InvalidInstanceID.NotFound", args[1], "not in this region")
    if op == "ec2 describe-instances":
        found = instance(opt("--instance-ids"))
        if not found:
            denied("InvalidInstanceID.NotFound", "DescribeInstances", f"The instance ID '{opt('--instance-ids')}' does not exist")
        print(json.dumps({"Reservations": [{"Instances": [found]}]}))
    elif op == "ec2 describe-images":
        if opt("--image-ids") not in read("images", read("image")).split():
            denied("InvalidAMIID.NotFound", "DescribeImages", f"The image id '[{opt('--image-ids')}]' does not exist")
        print(json.dumps({"Images": [{"ImageId": opt("--image-ids"), "State": "available"}]}))
    elif op == "ec2 stop-instances":
        if not has("never-stops"):
            (F / "state").write_text("stopped")
        print("{}")
    elif op == "ec2 wait":
        if args[2] == "instance-stopped":
            sys.exit(0 if read("state") == "stopped" else 255)
        sys.exit(255 if has("snapshot-stuck") else 0)
    elif op == "ec2 describe-iam-instance-profile-associations":
        rows = [] if has("disassociated") or read("state") in ("terminated", "shutting-down") else [{"AssociationId": "iip-assoc-0abc", "State": "associated"}]
        print(json.dumps({"IamInstanceProfileAssociations": rows}))
    elif op == "ec2 disassociate-iam-instance-profile":
        (F / "disassociated").touch()
        print("{}")
    elif op == "ec2 create-snapshot":
        print(f"snap-{counter('snapshots'):017d}")
    elif op == "iam get-instance-profile":
        print(json.dumps({"InstanceProfile": {"InstanceProfileName": opt("--instance-profile-name"),
                                              "Roles": [{"RoleName": read("profile-role", opt("--instance-profile-name"))}]}}))
    elif op == "s3api list-objects-v2":
        prefix, query = opt("--prefix"), opt("--query") or ""
        found = [k for k in read("seal").split() if k.startswith(prefix)]
        if not found and "sort_by(Contents," in query and "|| `[]`" not in query:
            fail("In function sort_by(), invalid type for value: None, expected one of: ['array'], received: \"null\"", 255)
        newest = found[-1] if found else None
        print(json.dumps(newest) if opt("--output") == "json" else (newest or "None"))
    elif op == "s3api list-object-versions":
        prefix = opt("--prefix")
        rows = []
        for p in store():
            key, version = p.name.split("__")
            key = key.replace("%", "/")
            if key.startswith(prefix):
                rows.append({"Key": key, "VersionId": version, "IsLatest": True, "LastModified": "2026-12-22T04:00:00+00:00"})
        print(json.dumps({"Versions": rows} if rows else {}))
    elif op == "s3api get-object":
        key, version = opt("--key"), opt("--version-id")
        src = F / "owners-store" / f"{key.replace('/', '%')}__{version}"
        if not src.exists():
            denied("NoSuchKey", "GetObject", "The specified key does not exist.")
        shutil.copy(src, args[-1])
        print(json.dumps({"VersionId": version}))
    elif op == "iam get-role-policy":
        p = F / f"policy-{opt('--role-name')}"
        if not p.exists():
            denied("NoSuchEntity", "GetRolePolicy", "The role policy cannot be found.")
        doc = json.loads(p.read_text())
        if has("policy-mangled"):
            doc["Statement"] = doc["Statement"][:1]
        print(json.dumps({"RoleName": opt("--role-name"), "PolicyName": opt("--policy-name"), "PolicyDocument": doc}))
    elif op == "iam put-role-policy":
        if has(f"fail-put-{opt('--role-name')}"):
            denied("AccessDenied", "PutRolePolicy", "Access Denied")
        shutil.copy(opt("--policy-document")[len("file://"):], F / f"policy-{opt('--role-name')}")
    else:
        fail(f"fake aws: unexpected {' '.join(args)}", 2)


def tf():
    line = " ".join(args)
    if line == "output -raw exchange_instance_id":
        print(read("tf-instance"))
    elif line == "output -raw database_backup_bucket":
        print(read("backup-bucket"))
    elif line == "output -raw exchange_public_ip":
        print("192.0.2.10")
    elif line == "state show -no-color aws_instance.exchange":
        if has("state-removed"):
            fail("No instance found for the given address!", 1)
        print(f'# aws_instance.exchange:\nresource "aws_instance" "exchange" {{\n    ami = "{read("image")}"\n    id  = "{read("state-id", read("tf-instance"))}"\n}}')
    elif line == "state rm aws_instance.exchange":
        (F / "state-removed").touch()
        if has("crash-after-rm"):
            (F / "crash-after-rm").unlink()
            sys.exit(1)
        print("Removed aws_instance.exchange")
    elif args[:1] == ["plan"]:
        sys.exit(1 if has("fail-plan") else 0)
    elif line == "show -json":
        n = counter("shows")
        print(read("plan2.json") if n >= 2 and has("plan2.json") else read("plan.json"))
    elif line == "apply":
        if has("fail-apply"):
            sys.exit(1)
        (F / "applies").write_text(str(int(read("applies", "0")) + 1))
        (F / "new-created").touch()
        (F / "tf-instance").write_text(read("new-instance"))
        (F / "state-id").write_text(read("new-instance"))
        (F / "state-removed").unlink(missing_ok=True)
        if has("crash-after-create"):
            (F / "crash-after-create").unlink()
            sys.exit(1)
    else:
        fail(f"fake pilot-tf.sh: unexpected {line}", 2)


def host_key():
    ip, iid, known = args[0], args[1], Path(args[2])
    if known.exists() and known.read_text().strip():
        if f"key-{iid}" not in known.read_text():
            fail(f"the host's key is not the one pinned in {known}", 1)
    else:
        known.write_text(f"192.0.2.10 ssh-ed25519 key-{iid}\n")


def compose_rest():
    rest = list(args[1:])
    while rest and rest[0] in ("-p", "-f", "--project-name", "--file"):
        rest = rest[2:]
    return rest


def psql(rest):
    sql = rest[rest.index("-c") + 1] if "-c" in rest else ""
    db = rest[rest.index("-d") + 1] if "-d" in rest else "postgres"
    if "pg_is_in_recovery" in sql:
        print(read("in-recovery", "f"))
    elif "max(seq)" in sql:
        if has("no-journal"):
            fail('psql: error: FATAL:  database "journal" does not exist', 2)
        print(read("journal-head", "90103"))
    elif "account_opened" in sql:
        print(read("opened"))
    elif "'balance'" in sql:
        print(read("balances"))
    elif db == "identity":
        if has("identity-unreadable"):
            fail('psql: error: FATAL:  database "identity" does not exist', 2)
        print(read("identity-rows"))
    elif "FROM identities" in sql:
        print(read("identities"))
    elif sql.startswith("TRUNCATE"):
        print("TRUNCATE TABLE")
        print(read("sessions-after", "0"))
    elif "FROM sessions" in sql:
        print(read("sessions-before", "9"))
    else:
        fail(f"fake psql: unexpected {sql}", 2)


def run_options(rest):
    opts, i = {}, 0
    while i < len(rest) and rest[i].startswith("-"):
        if rest[i] in ("--user", "--entrypoint", "-u", "-v", "-e", "--network"):
            opts.setdefault(rest[i], []).append(rest[i + 1])
            i += 2
        else:
            opts[rest[i]] = True
            i += 1
    return opts, rest[i], rest[i + 1:]


def mounts(opts):
    out = {}
    for v in opts.get("-v", []):
        parts = v.split(":")
        out[parts[1]] = parts[0]
    return out


def docker():
    if args[0] == "compose":
        rest = compose_rest()
        sub = rest[0]
        if sub == "config":
            print(json.dumps({"name": "fbx", "services": {"exchange": {"image": read("image-ref", "fbx-exchange:test")}}}))
        elif sub == "ps":
            print(read("running"))
        elif sub == "up":
            time.sleep(float(read("up-sleep", "0")))
            sys.exit(int(read("up-rc", "0")))
        elif sub == "exec":
            psql(rest)
        elif sub == "run":
            opts, service, cmd = run_options(rest[1:])
            entry = (opts.get("--entrypoint") or [""])[0]
            if service == "postgres" and entry == "pgbackrest":
                counter("restores")
                (F / "volume").write_text(read("volume-created", "2026-12-23T03:00:00Z"))
                if not has("restore-silent"):
                    print("P00 INFO: restore command end: completed successfully")
            elif service == "exchange" and entry == "/bin/sh":
                sys.exit(0 if has("marked") else 1)
            elif service == "exchange" and cmd == ["restore", "mark"]:
                rc = int(read("mark-rc", "0"))
                if rc == 0:
                    (F / "marked").touch()
                    print('{"marked":"/var/lib/fbx/recovery-pending"}')
                sys.exit(rc)
            elif service == "install":
                sys.exit(int(read("install-rc", "0")))
            elif service == "exchange" and cmd[:1] == ["restore"]:
                n = counter(f"n-{cmd[1]}")
                answer = F / f"restore-{cmd[1]}-{n}"
                if not answer.exists():
                    answer = F / f"restore-{cmd[1]}"
                rc, out = answer.read_text().split("\n", 1)
                print(out.strip())
                sys.exit(int(rc))
            else:
                fail(f"fake docker: unexpected compose run {rest}", 2)
        else:
            fail(f"fake docker: unexpected compose {rest}", 2)
    elif args[0] == "volume":
        if args[1] == "inspect":
            if not has("volume"):
                fail(f"Error response from daemon: get {args[-1]}: no such volume", 1)
            print(read("volume") if "-f" in args or "--format" in args else json.dumps([{"Name": args[-1], "CreatedAt": read("volume")}]))
        else:
            print(read("volumes"))
    elif args[0] == "ps":
        print(read("oneoff"))
    elif args[0] == "create":
        print("c0ffee")
    elif args[0] == "export":
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w") as t:
            for n in read("image-files").splitlines():
                info = tarfile.TarInfo(n)
                info.size = 0
                t.addfile(info, io.BytesIO(b""))
        sys.stdout.buffer.write(buf.getvalue())
    elif args[0] == "rm":
        (F / "removed-container").touch()
    elif args[0] == "exec":
        psql(args)
    elif args[0] == "run":
        opts, image, cmd = run_options(args[1:])
        (F / "cli-image").write_text(image)
        m = mounts(opts)
        if "put-object" in cmd:
            body = cmd[cmd.index("--body") + 1]
            shutil.copy(Path(m["/w"]) / Path(body).name, F / "put-object")
            (F / "put-key").write_text(cmd[cmd.index("--key") + 1])
            print('{"ETag": "x"}')
        elif "list-objects-v2" in cmd:
            q = cmd[cmd.index("--query") + 1]
            if "sort_by(Contents," in q and "|| `[]`" not in q:
                fail("In function sort_by(), invalid type for value: None, expected one of: ['array'], received: \"null\"", 255)
            print("null" if "--output" in cmd and cmd[cmd.index("--output") + 1] == "json" else "None")
        else:
            fail(f"fake docker: unexpected run {args}", 2)
    else:
        fail(f"fake docker: unexpected {args}", 2)


def ssh():
    remote = " ".join(args)
    if "tar -C" in remote:
        dest = F / "host-recovery"
        dest.mkdir(exist_ok=True)
        with tarfile.open(fileobj=io.BytesIO(sys.stdin.buffer.read()), mode="r") as t:
            t.extractall(dest, filter="data")
        for p in sorted(dest.rglob("*")):
            if p.is_file():
                digest = hashlib.sha256(p.read_bytes()).hexdigest()
                if has("copy-corrupt"):
                    digest = "0" * 64
                print(f"{digest}  /opt/fbx/recovery/rid/{p.relative_to(dest)}")
        return
    (F / "host-script").write_text(sys.stdin.read())
    print(read("host-out"))
    sys.exit(int(read("ssh-rc", "0")))


def curl():
    url = args[-1]
    if "169.254.169.254" in url:
        if "PUT" in args:
            print("token", end="")
        elif url.endswith("/meta-data/instance-id"):
            if has("no-imds"):
                fail("curl: (28) Connection timed out", 28)
            print(read("imds-instance"), end="")
        else:
            fail("curl: (22) 404", 22)
    elif "sts.us-east-1.amazonaws.com" in url:
        print(f"HTTP/1.1 302 Found\r\nDate: {read('aws-date')}\r\nContent-Length: 0\r\n\r\n", end="")
    else:
        fail(f"fake curl: unexpected {args}", 2)


{"aws": aws, "pilot-tf.sh": tf, "docker": docker, "ssh": ssh, "host-key.sh": host_key, "curl": curl}.get(name, lambda: None)()
if name == "pilot-play.sh" and has("fail-play"):
    sys.exit(1)
'''

failures = []


def claim(name, ok, detail=""):
    if ok:
        print(f"PASS {name}")
    else:
        failures.append(name)
        print(f"FAIL {name}: {detail}"[:2500])


def git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), "-c", "user.name=selftest", "-c", "user.email=selftest@example.invalid", *args],
                          capture_output=True, text=True, check=True).stdout.strip()


class Rig:
    def __init__(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.fake, self.config, self.bin = self.tmp / "fake", self.tmp / "config", self.tmp / "bin"
        self.repo = self.tmp / "repo"
        self.recovery = self.repo / "deploy" / "recovery"
        self.aws = self.repo / "deploy" / "aws"
        for d in (self.fake, self.config, self.bin, self.aws):
            d.mkdir(parents=True)
        if RECOVERY.is_dir():
            shutil.copytree(RECOVERY, self.recovery)
        else:
            self.recovery.mkdir(parents=True)
        (self.fake / "fake.py").write_text(FAKE)
        wrapper = '#!/usr/bin/env bash\nexec python3 -I "$FAKE/fake.py" {name} "$@"\n'
        for name in ("aws", "docker", "ssh", "curl"):
            (self.bin / name).write_text(wrapper.format(name=name))
            (self.bin / name).chmod(0o755)
        (self.bin / "hostname").write_text(f"#!/usr/bin/env bash\n[ \"$*\" = -s ] || exit 2\necho {HOST}\n")
        (self.bin / "hostname").chmod(0o755)
        for name in ("pilot-tf.sh", "pilot-play.sh", "host-key.sh"):
            (self.aws / name).write_text(wrapper.format(name=name))
            (self.aws / name).chmod(0o755)
        for k, v in {"account": ACCOUNT, "instance-id": OLD, "tf-instance": OLD, "state": "running", "host": HOST, "image": AMI,
                     "profile": "fbx-pilot-writer", "name": "fbx-pilot-exchange", "seal": SEAL, "backup-bucket": BUCKET,
                     "new-instance": NEW, "aws-date": AWS_DATE, "imds-instance": NEW}.items():
            self.put(k, v)
        (self.config / "pilot-exchange-known_hosts").write_text(f"192.0.2.10 ssh-ed25519 key-{OLD}\n")
        self.secrets = self.tmp / "secrets"
        self.secrets.mkdir()
        for n in ("master_key", "kratos.env", "pgbackrest.env"):
            (self.secrets / n).write_text("x\n")
        git(self.repo, "init", "-q")
        self.commit_repo()

    def commit_repo(self):
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "--allow-empty", "-m", "fixture")
        self.commit = git(self.repo, "rev-parse", "HEAD")
        return self.commit

    def put(self, name, value):
        (self.fake / name).write_text(value if value.endswith("\n") or value == "" else value + "\n")

    def touch(self, name):
        (self.fake / name).touch()

    def drop(self, name):
        (self.fake / name).unlink(missing_ok=True)

    def text(self, name, default=""):
        p = self.fake / name
        return p.read_text().strip() if p.exists() else default

    def list_owners(self, key, version, doc):
        d = self.fake / "owners-store"
        d.mkdir(exist_ok=True)
        (d / f"{key.replace('/', '%')}__{version}").write_text(doc if isinstance(doc, str) else json.dumps(doc))

    def log(self):
        p = self.fake / "log"
        return p.read_text() if p.exists() else ""

    def env(self, extra=None):
        return {**os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE": str(self.fake), "FBX_PILOT_CONFIG": str(self.config),
                "AWS_PROFILE": "fbx-pilot", "AWS_REGION": "us-west-2", **(extra or {})}

    def run(self, script, *args, env=None, clear_log=True, stdin=None):
        if clear_log:
            (self.fake / "log").write_text("")
        path = self.recovery / script
        if not path.is_file():
            return 127, "", f"{path} does not exist"
        r = subprocess.run(["bash", str(path), *args], env=self.env(env), capture_output=True, text=True, timeout=180, check=False, input=stdin)
        return r.returncode, r.stdout, r.stderr

    def record(self, rid="rid"):
        p = self.config / f"recovery-{rid}.jsonl"
        return [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []

    def writes(self):
        return [l for l in self.log().splitlines() if l.startswith("aws ") and any(w in l for w in WRITES)]

    def policy(self, role="fbx-pilot-writer"):
        p = self.fake / f"policy-{role}"
        return json.loads(p.read_text()) if p.exists() else None

    def done(self):
        shutil.rmtree(self.tmp, ignore_errors=True)


def events(record, step):
    return [l["event"] for l in record if l.get("step") == step]


def passed(record, step):
    found = [l for l in record if l.get("step") == step and l["event"] == "pass"]
    return found[-1] if found else {}


def sid(rid, kind):
    return "R" + rid.encode().hex() + kind


def owners_doc(rows, journal_head=90103, host=HOST):
    owners = sorted(({"account": a, "identity": i, "state": s} for a, i, s in rows), key=lambda o: (o["account"], o["identity"]))
    digest = hashlib.sha256(json.dumps(owners, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    return {"format": "fbx-owners-2", "host": host, "taken_at": "2026-12-22T04:00:00Z", "journal_head": journal_head,
            "owners": owners, "owners_sha256": digest}


LISTED = [(a, i, "open") for a, i in ACCOUNTS.items()] + [(LATE, LATE_IDENTITY, "opening")]


def case(name, body):
    rig = None
    try:
        rig = Rig()
        body(rig)
    except Exception as e:
        claim(name, False, f"{type(e).__name__}: {e}")
    finally:
        if rig:
            rig.done()


def seed_owners(rig, doc=None):
    rig.list_owners(f"owners/{HOST}-20261222T040000Z.json", "v1", doc or owners_doc(LISTED))


def fence(rig, *extra, rid="rid", disaster="D1"):
    return rig.run("fence.sh", rid, disaster, *extra)


def fence_tests():
    def control(rig):
        seed_owners(rig)
        rc, out, err = fence(rig)
        log = rig.log()
        arn = f"arn:aws:ec2:us-east-1:{ACCOUNT}:instance/{OLD}"
        docs = [rig.policy(r) for r in ("fbx-pilot-cert-writer", "fbx-pilot-writer")]
        def statement(doc, kind):
            return next((s for s in (doc or {}).get("Statement", []) if s.get("Sid") == sid("rid", kind)), {})
        fenced = all(statement(d, "Instance").get("Condition", {}).get("StringEquals", {}).get("ec2:SourceInstanceARN") == arn
                     and statement(d, "Sessions").get("Condition", {}).get("DateLessThan", {}).get("aws:TokenIssueTime") == FENCE_TIME for d in docs)
        rec = passed(rig.record(), "R1")
        claim("fence: a valid fence stops the instance, removes its profile and puts both denies, named for this recovery, on both writer roles",
              rc == 0 and f"aws ec2 stop-instances --region us-east-1 --instance-ids {OLD}" in log
              and "disassociate-iam-instance-profile --region us-east-1 --association-id iip-assoc-0abc" in log and fenced,
              f"exit {rc}, {err[-400:]}, {docs}")
        claim("fence: the fence time is AWS's clock (the Date of an STS answer), and the record says so",
              rec.get("fence") == FENCE_TIME and rec.get("fence_clock") == "aws-date" and "curl" in log and "sts.us-east-1.amazonaws.com" in log, f"{rec}")
        ec2 = [l for l in log.splitlines() if l.startswith("aws ec2 ")]
        claim("fence: every EC2 call names us-east-1 although AWS_REGION is us-west-2", ec2 and all("--region us-east-1" in l for l in ec2), "\n".join(ec2))
        claim("fence: the instance profile's role is resolved and is one of the fenced writer roles",
              "aws iam get-instance-profile --instance-profile-name fbx-pilot-writer" in log, log[-500:])
        listing = rig.config / "recovery-rid" / "R1-owners.json"
        lists = json.loads(listing.read_text()).get("lists", []) if listing.is_file() else []
        kept = lists and (rig.config / "recovery-rid" / lists[0]["file"]).is_file()
        claim("fence: every owners list of the fenced host is fetched by version, kept and its digest recorded",
              rc == 0 and len(lists) == 1 and lists[0].get("version") == "v1" and kept
              and lists[0].get("sha256") == hashlib.sha256((rig.config / "recovery-rid" / lists[0]["file"]).read_bytes()).hexdigest()
              and rec.get("owners_evidence") == hashlib.sha256(listing.read_bytes()).hexdigest() and rec.get("seal") == SEAL,
              f"{lists} {rec}")
        claim("fence: the record names the old instance, its host, AMI and profile",
              rec.get("old_instance") == OLD and rec.get("old_host") == HOST and rec.get("image_id") == AMI and rec.get("profile") == "fbx-pilot-writer"
              and rec.get("compromise") == "no", f"{rec}")
    case("fence control", control)

    def refused(name, setup, want, args=()):
        def body(rig):
            setup(rig)
            rc, out, err = fence(rig, *args)
            claim(name, rc != 0 and not rig.writes() and re.search(want, err), f"exit {rc}, writes {rig.writes()}, {err[-400:]}")
        case(name, body)

    refused("fence: credentials of another account are refused before any write", lambda r: r.put("account", "361248982964"), "361248982964")
    refused("fence: an instance not found, with no host name given, is refused before any write",
            lambda r: r.put("instance-id", "i-0aaaaaaaaaaaaaaaa"), "--host")
    refused("fence: an instance without the exchange's name tag is refused before any write", lambda r: r.put("name", "fbx-pilot-verifier"), "fbx-pilot-verifier")
    refused("fence: an instance whose profile's role is not a fenced writer role is refused before any write",
            lambda r: r.put("profile-role", "fbx-pilot-verifier"), "fbx-pilot-verifier")
    refused("fence: a terminated instance without its host name is refused before any write", lambda r: r.put("state", "terminated"), "--host")
    refused("fence: a host name that is not the instance's is refused before any write", lambda r: None, "ip-10-9-9-9", args=("--host", "ip-10-9-9-9"))

    def terminated(rig):
        rig.put("state", "terminated")
        seed_owners(rig)
        rc, out, err = fence(rig, "--host", HOST)
        log = rig.log()
        claim("fence: a terminated instance (the real shape: no DNS name, volume or profile) still gets both denies and passes",
              rc == 0 and rig.policy() and any(s.get("Sid") == sid("rid", "Sessions") for s in rig.policy()["Statement"])
              and "stop-instances" not in log and "disassociate" not in log and passed(rig.record(), "R1").get("state") == "terminated",
              f"exit {rc}, {err[-400:]}")
    case("terminated", terminated)

    def gone(rig):
        rig.put("instance-id", "i-0aaaaaaaaaaaaaaaa")
        rc, out, err = fence(rig, "--instance", OLD, "--host", HOST)
        rec = passed(rig.record(), "R1")
        claim("fence: an instance gone from describe-instances gets the session and ARN denies when its host is named, and the record says it is gone",
              rc == 0 and rig.policy() and rec.get("state") == "gone" and rec.get("image_id") == "" and "stop-instances" not in rig.log(),
              f"exit {rc}, {err[-400:]}, {rec}")
    case("gone", gone)

    def no_seal(rig):
        rig.put("seal", "secrets/ip-10-9-9-9-20261222T040000Z.tar.age")
        rc, out, err = fence(rig)
        claim("fence: no sealed secrets still fences (an empty listing, as the real CLI answers it), and records the seal as none",
              rc == 0 and rig.policy() and passed(rig.record(), "R1").get("seal") == "none", f"exit {rc}, {err[-400:]}")
    case("no seal", no_seal)

    def no_lists(rig):
        rc, out, err = fence(rig)
        listing = rig.config / "recovery-rid" / "R1-owners.json"
        claim("fence: no owners list is recorded as an empty listing, not a failure",
              rc == 0 and listing.is_file() and json.loads(listing.read_text()).get("lists") == [] and passed(rig.record(), "R1").get("owners_lists") == "0",
              f"exit {rc}, {err[-300:]}")
    case("no lists", no_lists)

    def stops(name, setup, want=""):
        def body(rig):
            setup(rig)
            rc, out, err = fence(rig)
            ev = events(rig.record(), "R1")
            claim(name, rc != 0 and "stop" in ev and "pass" not in ev and re.search(want, err), f"exit {rc}, {ev}, {err[-300:]}")
        case(name, body)
    stops("fence: a refused policy write stops the fence and records the stop", lambda r: r.touch("fail-put-fbx-pilot-writer"))
    stops("fence: a policy read back unlike the one written stops the fence", lambda r: r.touch("policy-mangled"), "read back")
    stops("fence: an instance that never reaches stopped stops the fence and names the forced stop", lambda r: r.touch("never-stops"), "--force")

    def compromise(rig):
        rc, out, err = fence(rig, "--compromise-suspected")
        claim("fence: a declared suspected compromise still fences and is recorded", rc == 0 and passed(rig.record(), "R1").get("compromise") == "yes",
              f"exit {rc}, {err[-300:]}")
    case("compromise", compromise)

    def after_r10_elsewhere(rig):
        rc1, _, err1 = fence(rig)
        (rig.config / "recovery-rid.jsonl").unlink()
        rig.put("tf-instance", NEW)
        rig.touch("new-created")
        rig.put("seal", f"{SEAL} secrets/ip-10-0-1-99-20261224T040000Z.tar.age")
        rc2, _, err2 = fence(rig)
        claim("fence: a second R1 from a machine without the record, after the new host serves, is refused and writes nothing",
              rc1 == 0 and rc2 != 0 and not rig.writes() and "recovery-fence" in err2 and "--after" in err2, f"{rc1} {err1[-200:]} / {rc2} {err2[-400:]}")
    case("after r10", after_r10_elsewhere)

    def other_id(rig):
        rc1, _, _ = fence(rig)
        rc2, _, err2 = fence(rig, rid="rid2")
        claim("fence: an R1 under another recovery id while a fence stands is refused and writes nothing",
              rc1 == 0 and rc2 != 0 and not rig.writes() and "rid" in err2, f"{rc1} / {rc2} {err2[-400:]}")
    case("other id", other_id)

    def months_later(rig):
        rc1, _, _ = fence(rig)
        rig.put("instance-id", NEW)
        rig.put("tf-instance", NEW)
        rig.put("state", "running")
        rig.put("launch-time", "2027-03-01T00:00:00+00:00")
        rig.put("aws-date", "Mon, 01 Mar 2027 10:00:00 GMT")
        rig.drop("disassociated")
        rc2, out2, err2 = fence(rig, "--after", "rid", rid="rid2")
        statements = rig.policy()["Statement"] if rig.policy() else []
        sids = [s.get("Sid") for s in statements]
        kept = next((s for s in statements if s.get("Sid") == sid("rid", "Instance")), {})
        claim("fence: a second incident months later, naming the earlier fence, adds its denies and keeps the earlier instance's deny",
              rc1 == 0 and rc2 == 0 and set(sids) == {sid("rid", "Sessions"), sid("rid", "Instance"), sid("rid2", "Sessions"), sid("rid2", "Instance")}
              and kept.get("Condition", {}).get("StringEquals", {}).get("ec2:SourceInstanceARN", "").endswith(OLD)
              and "would add" in out2, f"{rc1} / {rc2} {err2[-400:]} {sids}")
    case("months later", months_later)

    def after_unknown(rig):
        rc1, _, _ = fence(rig)
        rc2, _, err2 = fence(rig, "--after", "rid9", rid="rid2")
        claim("fence: --after naming a recovery that wrote no fence is refused and writes nothing", rc1 == 0 and rc2 != 0 and not rig.writes(), f"{rc2} {err2[-300:]}")
    case("after unknown", after_unknown)

    def after_old(rig):
        rc1, _, _ = fence(rig)
        rig.put("state", "running")
        rig.drop("disassociated")
        rc2, _, err2 = fence(rig, "--after", "rid", rid="rid2")
        claim("fence: --after naming the earlier fence is refused for an instance launched before that fence (it is the one already fenced)",
              rc1 == 0 and rc2 != 0 and not rig.writes() and "launched" in err2, f"{rc2} {err2[-300:]}")
    case("after old", after_old)

    def same_id_resume(rig):
        rig.touch("fail-put-fbx-pilot-writer")
        rc1, _, _ = fence(rig)
        rig.drop("fail-put-fbx-pilot-writer")
        rig.put("state", "stopped")
        rc2, _, err2 = fence(rig)
        sids = [s.get("Sid") for s in (rig.policy("fbx-pilot-cert-writer") or {}).get("Statement", [])]
        claim("fence: the same recovery's R1 after a stop runs again and holds its own denies once",
              rc1 != 0 and rc2 == 0 and sorted(sids) == sorted([sid("rid", "Sessions"), sid("rid", "Instance")]), f"{rc1} {rc2} {err2[-300:]} {sids}")
    case("same id resume", same_id_resume)

    def second_pass(rig):
        rc1, _, _ = fence(rig)
        rig.put("state", "running")
        rc2, _, err2 = fence(rig)
        claim("fence: a second fence by the same recovery after it passed is refused and writes nothing",
              rc1 == 0 and rc2 != 0 and not rig.writes() and "fenced" in err2, f"{rc1} {rc2} {err2[-300:]}")
    case("second pass", second_pass)

    def earlier_foreign(rig):
        rig.put("policy-fbx-pilot-writer", json.dumps({"Version": "2012-10-17", "Statement": [{"Sid": "Handwritten", "Effect": "Deny", "Action": "*", "Resource": "*"}]}))
        rc, out, err = fence(rig)
        claim("fence: a recovery-fence policy the scripts did not write is refused, shown and left alone",
              rc != 0 and not rig.writes() and "Handwritten" in err, f"exit {rc}, {err[-300:]}")
    case("foreign policy", earlier_foreign)


def certificate(path, key):
    subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(key)], check=True, capture_output=True)
    subprocess.run(["openssl", "req", "-new", "-x509", "-key", str(key), "-subj", "/CN=test", "-days", "2", "-out", str(path)],
                   check=True, capture_output=True)


def spki(path):
    pub = subprocess.run(["openssl", "x509", "-in", str(path), "-pubkey", "-noout"], check=True, capture_output=True).stdout
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=pub, check=True, capture_output=True).stdout
    return hashlib.sha256(der).hexdigest()


EIP_BEFORE = {"public_ip": "192.0.2.10", "allocation_id": "eipalloc-0abc", "instance": OLD, "domain": "vpc", "tags": None,
              "association_id": "eipassoc-0old", "network_interface": "eni-0old", "private_ip": "172.31.1.23", "private_dns": "ip-172-31-1-23.ec2.internal"}


def plan(*extra, eip_after=None, eip_unknown=None, instance_after=None, outputs=None, ami=AMI, eip_refs=None, drop=()):
    after = eip_after if eip_after is not None else {k: v for k, v in EIP_BEFORE.items()
                                                     if k not in ("instance", "association_id", "network_interface", "private_ip", "private_dns")}
    changes = [
        {"address": "aws_instance.exchange", "mode": "managed", "type": "aws_instance", "name": "exchange",
         "change": {"actions": ["create"], "before": None,
                    "after": instance_after or {"ami": AMI, "iam_instance_profile": "fbx-pilot-writer", "tags": {"Name": "fbx-pilot-exchange"}},
                    "after_unknown": {"id": True}}},
        {"address": "aws_eip.exchange", "mode": "managed", "type": "aws_eip", "name": "exchange",
         "change": {"actions": ["update"], "before": EIP_BEFORE, "after": after,
                    "after_unknown": eip_unknown or {"instance": True, "association_id": True, "network_interface": True, "private_ip": True, "private_dns": True}}},
        {"address": "aws_s3_bucket.records", "mode": "managed", "type": "aws_s3_bucket", "name": "records",
         "change": {"actions": ["no-op"], "before": {"bucket": "b"}, "after": {"bucket": "b"}, "after_unknown": {}}},
    ]
    changes = [c for c in changes if c["address"] not in drop]
    return json.dumps({
        "format_version": "1.2", "variables": {"exchange_ami": {"value": ami}},
        "resource_changes": changes + list(extra),
        "output_changes": outputs or {"exchange_instance_id": {"actions": ["update"], "before": OLD, "after_unknown": True},
                                      "exchange_public_ip": {"actions": ["no-op"], "before": "192.0.2.10", "after": "192.0.2.10", "after_unknown": False}},
        "configuration": {"root_module": {"resources": [{"address": "aws_eip.exchange", "expressions": {
            "instance": {"references": eip_refs or ["aws_instance.exchange.id", "aws_instance.exchange"]}}}]}},
    })


def host_out(custody, operators, unit="disabled"):
    return "\n".join(["secrets master_key kratos.env pgbackrest.env", "moved /opt/fbx/state/secrets /opt/fbx/state/secrets.fresh",
                      f"unit {unit}", "volume ", "dropin 2", f"FBX_CUSTODY_LEAF_KEYS={custody}", f"FBX_OPERATOR_LEAF_KEYS={operators}"])


class NewHost:
    def __init__(self, rig, disaster="D1", fence_args=(), lists=True):
        self.rig = rig
        certs = rig.tmp / "certs"
        certs.mkdir()
        self.certs = []
        for n in ("custody", "op1", "op2"):
            certificate(certs / f"{n}.pem", certs / f"{n}-key.pem")
            self.certs.append(str(certs / f"{n}.pem"))
        self.custody = spki(self.certs[0])
        self.operators = f"{spki(self.certs[1])},{spki(self.certs[2])}"
        rig.put("plan.json", plan())
        rig.put("host-out", host_out(self.custody, self.operators))
        if lists:
            seed_owners(rig)
        rc, _, err = fence(rig, *fence_args, disaster=disaster)
        if rc != 0:
            raise RuntimeError(f"the fence did not pass: {err[-300:]}")

    def run(self, *args, certs=True, phase="production", commit=None):
        return self.rig.run("new-host.sh", "rid", commit or self.rig.commit, phase, *args, *(self.certs if certs else []))


def tf_calls(log):
    return [l[len("pilot-tf.sh "):] for l in log.splitlines() if l.startswith("pilot-tf.sh ")]


def new_host_case(name, check, setup=None, **kw):
    def body(rig):
        n = NewHost(rig, **{k: v for k, v in kw.items() if k in ("disaster", "fence_args", "lists")})
        if setup:
            setup(n)
        rc, out, err = n.run(**{k: v for k, v in kw.items() if k in ("certs", "phase")})
        check(n, rc, out, err)
    case(name, body)


def new_host_tests():
    def control(n, rc, out, err):
        rig = n.rig
        log = rig.log()
        calls = tf_calls(log)
        lines = log.splitlines()
        plays = [l for l in lines if l.startswith("pilot-play.sh ")]
        rec = passed(rig.record(), "R2")
        images = next((i for i, l in enumerate(lines) if "describe-images" in l), None)
        removed = next((i for i, l in enumerate(lines) if l.startswith("pilot-tf.sh state rm")), None)
        claim("new host: a valid R2 checks the AMI, records and removes the state entry, checks the plan, applies it and plays with the stack stopped",
              rc == 0 and images is not None and removed is not None and images < removed
              and calls[:7] == ["state show -no-color aws_instance.exchange", "state rm aws_instance.exchange", f"plan -var exchange_ami={AMI}",
                                "show -json", "show -json", "apply", "output -raw exchange_instance_id"]
              and len(plays) == 2 and all(p.startswith(f"pilot-play.sh {rig.commit} stack_running=false") for p in plays)
              and rec.get("new_instance") == NEW, f"exit {rc}, calls {calls}, plays {plays}, {err[-500:]}")
        moved = rig.config / "recovery-rid" / "R2-old-exchange-known_hosts"
        claim("new host: the old host's pinned key goes to the evidence so the new host's key is pinned",
              moved.is_file() and f"key-{OLD}" in moved.read_text() and f"key-{NEW}" in (rig.config / "pilot-exchange-known_hosts").read_text(),
              "the pin was not moved")
        claim("new host: the custody overlay gets the leaf-key digests computed from the certificates",
              len(plays) == 2 and f"custody_leaf_keys={n.custody}" in plays[1] and f"operator_leaf_keys={n.operators}" in plays[1], f"{plays}")
        host = rig.fake / "host-recovery"
        r2 = json.loads((host / "r2.json").read_text()) if (host / "r2.json").is_file() else {}
        listing = json.loads((rig.config / "recovery-rid" / "R1-owners.json").read_text())["lists"]
        claim("new host: the host gets R1 and R2's record (old host, new instance, commit) and the owners lists R1 kept, with their digests",
              r2.get("recovery") == "rid" and r2.get("old_host") == HOST and r2.get("new_instance") == NEW and r2.get("commit") == rig.commit
              and [o["sha256"] for o in r2.get("owners", [])] == [l["sha256"] for l in listing]
              and all((host / o["file"]).is_file() and hashlib.sha256((host / o["file"]).read_bytes()).hexdigest() == o["sha256"] for o in r2.get("owners", [])),
              f"{r2}")
    new_host_case("control", control)

    def no_change(name, setup, want=""):
        def check(n, rc, out, err):
            calls = tf_calls(n.rig.log())
            claim(name, rc != 0 and "state rm aws_instance.exchange" not in calls and "apply" not in calls and re.search(want, err),
                  f"exit {rc}, {calls}, {err[-400:]}")
        new_host_case(name, check, setup)

    def dirty(n):
        (n.rig.recovery / "stray.txt").write_text("x\n")
    no_change("new host: a checkout with changes is refused before state rm", dirty, "changes|clean")

    def other_head_check(n, rc, out, err):
        calls = tf_calls(n.rig.log())
        claim("new host: a checkout at another commit than the one given is refused before state rm",
              rc != 0 and "state rm aws_instance.exchange" not in calls, f"exit {rc}, {calls}, {err[-300:]}")
    def other_head_body(rig):
        n = NewHost(rig)
        first = rig.commit
        (rig.repo / "later.txt").write_text("x\n")
        rig.commit_repo()
        rc, out, err = n.run(commit=first)
        other_head_check(n, rc, out, err)
    case("other head", other_head_body)

    no_change("new host: an AMI that no longer exists is refused before state rm", lambda n: n.rig.put("images", "ami-0ffffffffffffffff"), AMI)
    no_change("new host: a fence that recorded no sealed secrets is refused before state rm", lambda n: n.rig.record() and _set_r1(n.rig, seal="none"), "seal")
    no_change("new host: a fence that recorded a suspected compromise is refused before state rm", lambda n: _set_r1(n.rig, compromise="yes"), "compromise")
    no_change("new host: an old host whose profile is not the phase's is refused before state rm", lambda n: _set_r1(n.rig, profile="fbx-pilot-cert-writer"), "profile")

    def not_applied(name, planted):
        def setup(n):
            n.rig.put("plan.json", planted)
        def check(n, rc, out, err):
            calls = tf_calls(n.rig.log())
            claim(name, rc != 0 and "apply" not in calls and "show -json" in calls, f"exit {rc}, {calls}, {err[-400:]}")
        new_host_case(name, check, setup)

    not_applied("new host: a plan whose AMI variable is not the old host's (pilot.tfvars won) is not applied", plan(ami="ami-0123456789abcdef0"))
    not_applied("new host: a plan with one extra change is not applied", plan(
        {"address": "aws_iam_role_policy.writer", "mode": "managed", "type": "aws_iam_role_policy", "name": "writer",
         "change": {"actions": ["update"], "before": {"policy": "a"}, "after": {"policy": "b"}, "after_unknown": {}}}))
    not_applied("new host: a plan that destroys a bucket is not applied", plan(
        {"address": "aws_s3_bucket.backup", "mode": "managed", "type": "aws_s3_bucket", "name": "backup",
         "change": {"actions": ["delete"], "before": {"bucket": "b"}, "after": None, "after_unknown": {}}}))
    not_applied("new host: a plan that reads a data source at apply time is not applied", plan(
        {"address": "data.aws_ami.latest", "mode": "data", "type": "aws_ami", "name": "latest",
         "change": {"actions": ["read"], "before": None, "after": {}, "after_unknown": {"id": True}}, "action_reason": "read_because_dependency_pending"}))
    not_applied("new host: a no-op entry carrying replace paths is not applied", plan(
        {"address": "aws_s3_bucket.mail", "mode": "managed", "type": "aws_s3_bucket", "name": "mail",
         "change": {"actions": ["no-op"], "before": {}, "after": {}, "after_unknown": {}, "replace_paths": [["bucket"]]}}))
    not_applied("new host: two entries for one address are not applied", plan(json.loads(plan())["resource_changes"][0]))
    not_applied("new host: a deposed entry is not applied", plan(
        {"address": "aws_s3_bucket.records", "mode": "managed", "type": "aws_s3_bucket", "name": "records", "deposed": "00000001",
         "change": {"actions": ["delete"], "before": {}, "after": None, "after_unknown": {}}}))
    not_applied("new host: a plan that changes the Elastic IP's address is not applied",
                plan(eip_unknown={"instance": True, "public_ip": True}, eip_after={"allocation_id": "eipalloc-0abc", "domain": "vpc", "tags": None}))
    not_applied("new host: a plan that changes the Elastic IP's allocation is not applied",
                plan(eip_after={"public_ip": "192.0.2.10", "allocation_id": "eipalloc-0new", "domain": "vpc", "tags": None}))
    not_applied("new host: a plan that also changes the Elastic IP's tags is not applied",
                plan(eip_after={"public_ip": "192.0.2.10", "allocation_id": "eipalloc-0abc", "domain": "vpc", "tags": {"x": "y"}}))
    not_applied("new host: a plan that moves the Elastic IP to anything but the new instance is not applied",
                plan(eip_refs=["aws_instance.verifier[0].id"]))
    not_applied("new host: a plan that changes another output is not applied",
                plan(outputs={"exchange_instance_id": {"actions": ["update"], "before": OLD, "after_unknown": True},
                              "exchange_public_ip": {"actions": ["update"], "before": "192.0.2.10", "after_unknown": True}}))
    not_applied("new host: a plan whose new instance has another profile is not applied",
                plan(instance_after={"ami": AMI, "iam_instance_profile": "fbx-pilot-cert-writer", "tags": {"Name": "fbx-pilot-exchange"}}))

    def swapped(n):
        n.rig.put("plan2.json", plan({"address": "aws_s3_bucket.backup", "mode": "managed", "type": "aws_s3_bucket", "name": "backup",
                                       "change": {"actions": ["delete"], "before": {}, "after": None, "after_unknown": {}}}))
    def swapped_check(n, rc, out, err):
        claim("new host: a plan changed between its check and the apply is not applied", rc != 0 and "apply" not in tf_calls(n.rig.log()), f"{rc} {err[-300:]}")
    new_host_case("swapped", swapped_check, swapped)

    def crash_create(rig):
        n = NewHost(rig)
        rig.touch("crash-after-create")
        rc1, _, _ = n.run()
        rc2, _, err2 = n.run()
        claim("new host: a run after an apply that made the instance and died reconciles it from the state and does not apply again",
              rc1 != 0 and rc2 == 0 and rig.text("applies") == "1" and passed(rig.record(), "R2").get("new_instance") == NEW, f"{rc1} {rc2} {err2[-400:]}")
    case("crash after create", crash_create)

    def crash_rm(rig):
        n = NewHost(rig)
        rig.touch("crash-after-rm")
        rc1, _, _ = n.run()
        rc2, _, err2 = n.run()
        calls = tf_calls(rig.log())
        claim("new host: a run after state rm died before it was recorded goes on without a second state rm",
              rc1 != 0 and rc2 == 0 and "state rm aws_instance.exchange" not in calls, f"{rc1} {rc2} {calls} {err2[-300:]}")
    case("crash after rm", crash_rm)

    def same_id(n):
        n.rig.put("new-instance", OLD)
    def same_checked(n, rc, out, err):
        plays = [l for l in n.rig.log().splitlines() if l.startswith("pilot-play.sh ")]
        claim("new host: an apply that leaves the old instance id is refused before the plays", rc != 0 and not plays, f"exit {rc}, {plays}, {err[-300:]}")
    new_host_case("same id", same_checked, same_id)

    def one_key(n):
        n.certs[2] = n.certs[1]
    no_change("new host: two operator certificates with one key are refused before Terraform", one_key, "operator")

    def custody_operator(n):
        n.certs[0] = n.certs[1]
    no_change("new host: a custody certificate holding an operator's key is refused before Terraform", custody_operator, "custody")

    def no_certs_check(n, rc, out, err):
        claim("new host: a production host without the certificates is refused before Terraform", rc != 0 and not tf_calls(n.rig.log()), f"{rc} {err[-200:]}")
    new_host_case("no certs", no_certs_check, certs=False)

    def unit_enabled(n):
        n.rig.put("host-out", host_out(n.custody, n.operators, unit="enabled"))
    def unit_checked(n, rc, out, err):
        rec = n.rig.record()
        claim("new host: an enabled unit on the new host stops R2", rc != 0 and "stop" in events(rec, "R2") and "pass" not in events(rec, "R2"),
              f"exit {rc}, {events(rec, 'R2')}, {err[-300:]}")
        n.rig.put("host-out", host_out(n.custody, n.operators))
        rc2, _, err2 = n.run()
        calls = tf_calls(n.rig.log())
        claim("new host: a run after the stop does not remove or apply again, and passes",
              rc2 == 0 and "state rm aws_instance.exchange" not in calls and "apply" not in calls and "pass" in events(n.rig.record(), "R2"),
              f"exit {rc2}, {calls}, {err2[-300:]}")
    new_host_case("unit enabled", unit_checked, unit_enabled)

    def copy_corrupt(n):
        n.rig.touch("copy-corrupt")
    def copy_checked(n, rc, out, err):
        claim("new host: a record copied to the host with other digests stops R2", rc != 0 and "pass" not in events(n.rig.record(), "R2"), f"{rc} {err[-300:]}")
    new_host_case("copy corrupt", copy_checked, copy_corrupt)

    def d2(rig):
        n = NewHost(rig, disaster="D2")
        rig.touch("snapshot-stuck")
        rc1, _, err1 = n.run()
        calls1 = tf_calls(rig.log())
        rig.drop("snapshot-stuck")
        rc2, _, err2 = n.run()
        snaps = [l for l in rig.log().splitlines() if "create-snapshot" in l]
        claim("new host: in D2 a stuck evidence snapshot stops R2 before state rm, and the next run waits for the same snapshot",
              rc1 != 0 and "state rm aws_instance.exchange" not in calls1 and rc2 == 0 and not snaps and rig.text("snapshots") == "1"
              and any(l.get("event") == "snapshot" for l in rig.record()), f"{rc1} {err1[-200:]} / {rc2} {err2[-300:]} {snaps}")
    case("d2", d2)

    def no_list_refused(rig):
        n = NewHost(rig, lists=False)
        rc, _, err = n.run()
        claim("new host: a fence that found no owners list is refused without the two signed approvals", rc != 0 and "state rm aws_instance.exchange" not in tf_calls(rig.log())
              and "no-owners-list" in err, f"{rc} {err[-300:]}")
    case("no list", no_list_refused)

    def no_list_waived(rig):
        n = NewHost(rig, lists=False)
        s = Signers(rig)
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op2")])
        n.run()
        statement = s.statement("no-owners-list")
        sigs = [s.sign("op1", statement, "a.sig"), s.sign("op2", statement, "b.sig")]
        rc, _, err = n.run("--no-owners-list", *sigs)
        r2 = json.loads((rig.fake / "host-recovery" / "r2.json").read_text()) if (rig.fake / "host-recovery" / "r2.json").is_file() else {}
        claim("new host: with no owners list, two signed approvals of the statement that none existed let R2 pass and go to the host",
              rc == 0 and r2.get("owners") == [] and (r2.get("owners_waiver") or {}).get("statement") == statement.strip(), f"{rc} {err[-400:]} {r2}")
    case("no list waived", no_list_waived)

    def tf_order(rig):
        work = rig.tmp / "pilot-tf"
        (work / "bin").mkdir(parents=True)
        shutil.copy(AWS_DIR / "pilot-tf.sh", work / "pilot-tf.sh")
        (work / "bin" / "terraform").write_text('#!/usr/bin/env bash\necho "$*" >> "$TFLOG"\n')
        (work / "bin" / "aws").write_text(f"#!/usr/bin/env bash\necho {ACCOUNT}\n")
        for f in (work / "bin").iterdir():
            f.chmod(0o755)
        cfg = work / "config"
        cfg.mkdir()
        for n, v in (("pilot.tfvars", "exchange_ami = \"ami-tfvars\"\n"), ("try-host-operator-cidr", "192.0.2.1/32\n"), ("try-host-ssh.pub", "ssh-ed25519 AAAA x\n")):
            (cfg / n).write_text(v)
        env = {**os.environ, "PATH": f"{work / 'bin'}:{os.environ['PATH']}", "FBX_PILOT_CONFIG": str(cfg), "TFLOG": str(work / "log")}
        r = subprocess.run(["bash", str(work / "pilot-tf.sh"), "plan", "-var", f"exchange_ami={AMI}"], env=env, capture_output=True, text=True, timeout=60)
        planned = [l for l in (work / "log").read_text().splitlines() if " plan " in f" {l} "] if (work / "log").exists() else []
        args = planned[0].split() if planned else []
        claim("pilot-tf.sh: a command-line -var comes after pilot.tfvars, so it wins, as Terraform takes the last value given",
              r.returncode == 0 and args and args.index(f"exchange_ami={AMI}") > next(i for i, a in enumerate(args) if a.startswith("-var-file=")),
              f"{r.returncode} {planned} {r.stderr[-300:]}")
    case("pilot-tf order", tf_order)


def _rewrite_r1(rig, **fields):
    p = rig.config / "recovery-rid.jsonl"
    lines = [json.loads(l) for l in p.read_text().splitlines()]
    for l in lines:
        if l.get("step") == "R1" and l["event"] == "pass":
            l.update(fields)
    p.write_text("".join(json.dumps(l, separators=(",", ":")) + "\n" for l in lines))
    return True


def _set_r1(rig, **fields):
    return _rewrite_r1(rig, **fields)


def _retarget(rig):
    p = rig.config / "recovery-rid.jsonl"
    if not p.exists():
        return
    lines = [json.loads(l) for l in p.read_text().splitlines()]
    for l in lines:
        if l.get("step") == "R2" and "commit" in l:
            l["commit"] = rig.commit
    p.write_text("".join(json.dumps(l, separators=(",", ":")) + "\n" for l in lines))


def restore_answer(rig, sub, rc, body, n=None):
    rig.put(f"restore-{sub}" + (f"-{n}" if n else ""), f"{rc}\n{json.dumps(body)}")


class Recover:
    def __init__(self, rig, lists=None, waiver=None):
        self.rig = rig
        r = rig
        self.dir = r.tmp / "recovery-dir"
        r.put("image-files", "usr/local/bin/fbx-exchange\nusr/local/bin/fbx-chronyc\netc/passwd")
        opened = [f"{a} {i + 2}" for i, a in enumerate(ACCOUNTS)] + [f"{LATE} 90200"]
        r.put("opened", "\n".join(opened))
        r.put("balances", "\n".join(f"{a} BTC 100 0" for a in ACCOUNTS))
        r.put("identity-rows", "\n".join(f"{a} {i} open" for a, i in ACCOUNTS.items()))
        r.put("identities", "\n".join(ACCOUNTS.values()))
        head = "4074aaaa:91778:abcd"
        restore_answer(r, "check", 3, {"state": "behind", "head": "4074aaaa:90103:aaaa"}, 1)
        restore_answer(r, "catch-up", 0, {"state": "level", "head": head, "added": ["x"]})
        restore_answer(r, "check", 0, {"state": "level", "head": head}, 2)
        restore_answer(r, "verify", 0, {"head": head, "checkpoint": "4074aaaa:90000:ffff", "records": 1778, "segments": 120, "limit": 350000})
        restore_answer(r, "suspend-keys", 0, {"suspended": 6})
        self.head = head
        self.write_r2([owners_doc(LISTED, journal_head=90300)] if lists is None else lists, waiver)

    def write_r2(self, docs, waiver=None, **override):
        d = self.dir / "rid"
        (d / "owners").mkdir(parents=True, exist_ok=True)
        owners = []
        for n, doc in enumerate(docs):
            text = doc if isinstance(doc, str) else json.dumps(doc)
            f = f"owners/{HOST}-2026122{n}T040000Z.json.v{n}.json"
            (d / f).write_text(text)
            owners.append({"file": f, "key": f"owners/{HOST}-2026122{n}T040000Z.json", "version": f"v{n}", "sha256": hashlib.sha256(text.encode()).hexdigest()})
        r2 = {"format": "fbx-recovery-r2-1", "recovery": "rid", "old_instance": OLD, "old_host": HOST, "new_instance": NEW,
              "commit": "0" * 40, "owners": owners, "owners_waiver": waiver, **override}
        (d / "r2.json").write_text(json.dumps(r2))

    def env(self, extra=None):
        return {"FBX_COMPOSE": "-p fbx -f compose.yaml", "FBX_RECOVERY_DIR": str(self.dir), "FBX_SECRETS_DIR": str(self.rig.secrets), **(extra or {})}

    def run(self, *args, extra=None, clear_log=True):
        return self.rig.run("recover.sh", "rid", *args, env=self.env(extra), clear_log=clear_log)

    def steps(self):
        p = self.dir / "rid" / "steps.jsonl"
        out = []
        if p.exists():
            for l in p.read_text().splitlines():
                try:
                    out.append(json.loads(l))
                except ValueError:
                    out.append({"event": "torn"})
        return out

    def last(self, step):
        e = [l["event"] for l in self.steps() if l.get("step") == step]
        return e[-1] if e else None


def recover_case(name, check, plant=None, args=("run",), extra=None, lists=None, waiver=None):
    def body(rig):
        c = Recover(rig, lists=lists, waiver=waiver)
        if plant:
            plant(c)
        rc, out, err = c.run(*args, extra=extra)
        check(c, rc, out, err)
    case(name, body)


def nothing_restored(name, want):
    def check(c, rc, out, err):
        log = c.rig.log()
        claim(name, rc != 0 and "pgbackrest" not in log and "restore mark" not in log and re.search(want, err), f"exit {rc}, {err[-400:]}")
    return check


def stops_at(name, step, absent=None, want=""):
    def check(c, rc, out, err):
        later = STEPS[STEPS.index(step) + 1:]
        claim(name, rc != 0 and c.last(step) == "stop" and all(c.last(s) is None for s in later) and (absent is None or absent not in c.rig.log())
              and re.search(want, err), f"exit {rc}, {[(s, c.last(s)) for s in STEPS]}, {err[-400:]}")
    return check


def recover_tests():
    def control(c, rc, out, err):
        log = c.rig.log()
        claim("recover: a valid recovery passes R4 to R8 on R2's host, each step recorded with its evidence",
              rc == 0 and all(c.last(s) == "pass" for s in STEPS) and all((c.dir / "rid" / f"{s}.txt").is_file() for s in STEPS)
              and all(len(l.get("sha256", "")) == 64 for l in c.steps() if l.get("event") == "pass"), f"exit {rc}, {[(s, c.last(s)) for s in STEPS]}, {err[-600:]}")
        claim("recover: the instance proves it is R2's new host through the instance metadata service before anything is restored",
              "169.254.169.254/latest/meta-data/instance-id" in log and log.index("instance-id") < log.index("pgbackrest"), log[:600])
        lines = log.splitlines()
        count = next((i for i, l in enumerate(lines) if "count(*) FROM sessions" in l and "TRUNCATE" not in l), None)
        truncate = next((i for i, l in enumerate(lines) if "TRUNCATE" in l), None)
        claim("recover: the sessions are counted before they are truncated", count is not None and truncate is not None and count < truncate, f"{count} {truncate}")
        claim("recover: R8 passes on the list R1 kept and names the lost owner it lists",
              re.search(rf"^lost-owner-listed {LATE} identity {LATE_IDENTITY}", out, re.M) and re.search(r"^PASS owners", out, re.M), out[-600:])
        claim("recover: the fresh database volume's creation is recorded at R4", passed_step(c, "R4.restore_database").get("volume_created") == "2026-12-23T03:00:00Z",
              f"{passed_step(c, 'R4.restore_database')}")
    recover_case("control", control)

    recover_case("not r2 host", nothing_restored("recover: a host that is not R2's new instance is refused before anything is restored", NEW),
                 plant=lambda c: c.rig.put("imds-instance", "i-0eeeeeeeeeeeeeeee"))
    recover_case("no imds", nothing_restored("recover: a host whose instance metadata cannot be read is refused before anything is restored", "metadata"),
                 plant=lambda c: c.rig.touch("no-imds"))
    recover_case("no r2", nothing_restored("recover: no R2 record on the host is refused before anything is restored", "r2.json"),
                 plant=lambda c: (c.dir / "rid" / "r2.json").unlink())
    recover_case("other r2", nothing_restored("recover: an R2 record of another recovery is refused before anything is restored", "rid9"),
                 plant=lambda c: c.write_r2([owners_doc(LISTED)], recovery="rid9"))
    recover_case("image", nothing_restored(f"recover: an exchange image holding {FIXTURE} is refused before anything is restored", FIXTURE),
                 plant=lambda c: c.rig.put("image-files", f"usr/local/bin/fbx-exchange\nusr/local/bin/{FIXTURE}"))
    recover_case("scripts", nothing_restored(f"recover: a recovery script calling {FIXTURE} is refused before anything is restored", "late.sh"),
                 plant=lambda c: (c.rig.recovery / "late.sh").write_text(f"#!/usr/bin/env bash\n{FIXTURE} --at 5 --generation {'0' * 32}\n"))
    recover_case("r3", nothing_restored("recover: a secrets directory without R3's files is refused before anything is restored", "pgbackrest.env"),
                 plant=lambda c: (c.rig.secrets / "pgbackrest.env").unlink())
    recover_case("oneoff", nothing_restored("recover: a one-off container of an earlier attempt still running is refused", "one-off"),
                 plant=lambda c: c.rig.put("oneoff", "deadbeef"))
    for bad in ("601", "0", "ten"):
        recover_case(f"bound {bad}", nothing_restored(f"recover: a PostgreSQL wait of {bad!r} is refused (1 to the runbook's 600 s)", "FBX_RECOVERY_PROMOTE_S"),
                     extra={"FBX_RECOVERY_PROMOTE_S": bad})

    def volume_exists(c):
        c.rig.put("volume", "2026-12-20T00:00:00Z")
    recover_case("volume exists", stops_at("recover: an existing database volume stops R4 before pgBackRest, naming what to do", "R4.restore_database", "pgbackrest", "owner decides"),
                 plant=volume_exists)
    recover_case("silent", stops_at("recover: a restore that does not report success stops R4", "R4.restore_database", "up -d --wait postgres"),
                 plant=lambda c: c.rig.touch("restore-silent"))
    recover_case("unmarked", stops_at("recover: a restore that could not mark the data volume stops R4", "R4.restore_database", "up -d --wait postgres"),
                 plant=lambda c: c.rig.put("mark-rc", "2"))
    recover_case("in recovery", stops_at("recover: PostgreSQL still in recovery at the bound stops R5", "R5.postgres", "run --rm install"),
                 plant=lambda c: c.rig.put("in-recovery", "t"), extra={"FBX_RECOVERY_PROMOTE_S": "1"})

    def slow_up(rig):
        c = Recover(rig)
        rig.put("up-sleep", "40")
        t = time.monotonic()
        rc, _, err = c.run("run", extra={"FBX_RECOVERY_PROMOTE_S": "2"})
        took = time.monotonic() - t
        claim("recover: R5's bound covers starting PostgreSQL too, so a start that does not return within it stops R5 at the bound",
              rc != 0 and c.last("R5.postgres") == "stop" and took < 30, f"{rc} {took:.1f} s {err[-200:]}")
    case("slow up", slow_up)

    recover_case("no journal", stops_at("recover: a restored cluster without the journal database stops R5", "R5.postgres", "run --rm install"),
                 plant=lambda c: c.rig.touch("no-journal"))
    recover_case("ahead", stops_at("recover: a database ahead of the archive stops R6 before catch-up", "R6.catch_up", "restore catch-up"),
                 plant=lambda c: restore_answer(c.rig, "check", 4, {"state": "ahead", "head": "4074aaaa:90110:aaaa"}, 1))
    recover_case("differs", stops_at("recover: a catch-up head that is not the final check's stops R6", "R6.catch_up", "restore verify"),
                 plant=lambda c: restore_answer(c.rig, "check", 0, {"state": "level", "head": "4074aaaa:91777:eeee"}, 2))
    recover_case("verify", stops_at("recover: a verified head that is not H_archive stops R7", "R7.verify", "suspend-keys"),
                 plant=lambda c: restore_answer(c.rig, "verify", 0, {"head": "4074aaaa:91770:eeee", "checkpoint": "x", "records": 3, "segments": 1, "limit": 350000}))
    recover_case("verify refused", stops_at("recover: a refused bounded verification stops R7", "R7.verify", "suspend-keys"),
                 plant=lambda c: restore_answer(c.rig, "verify", 2, {}))
    recover_case("suspend failed", stops_at("recover: a failed key suspension stops R8 before any session is touched", "R8.keys_and_sessions", "TRUNCATE"),
                 plant=lambda c: restore_answer(c.rig, "suspend-keys", 2, {}))
    recover_case("sessions", stops_at("recover: sessions left after the truncation stop R8", "R8.keys_and_sessions", "FROM identities"),
                 plant=lambda c: c.rig.put("sessions-after", "3"))
    recover_case("prove", stops_at("recover: an owner Kratos does not hold stops R8", "R8.prove_owners"),
                 plant=lambda c: c.rig.put("identities", "\n".join(list(ACCOUNTS.values())[:2])))

    def tampered(c):
        f = next((c.dir / "rid" / "owners").iterdir())
        f.write_text(json.dumps(owners_doc(LISTED[:2], journal_head=90300)))
    recover_case("tampered", stops_at("recover: an owners list whose bytes are not the ones R1 kept stops R8", "R8.prove_owners", want="R1"), plant=tampered)
    recover_case("other host", stops_at("recover: an owners list of another host than the fenced one stops R8", "R8.prove_owners"),
                 lists=[owners_doc(LISTED, journal_head=90300, host="ip-10-9-9-9")])
    bad = owners_doc(LISTED, journal_head=90300)
    bad["owners"] = bad["owners"][:-1]
    recover_case("own digest", stops_at("recover: an owners list that does not match its own digest stops R8", "R8.prove_owners"), lists=[bad])
    changed = [(a, "55555555-5555-4555-8555-555555555555" if a == "bb" * 16 else i, s) for a, i, s in LISTED]
    recover_case("changed owner", stops_at("recover: an account whose owner changed since the list stops R8", "R8.prove_owners"),
                 lists=[owners_doc(changed, journal_head=90300)])
    recover_case("vanished", stops_at("recover: an account the list names that the restore no longer knows stops R8", "R8.prove_owners"),
                 lists=[owners_doc(LISTED + [("ee" * 16, "66666666-6666-4666-8666-666666666666", "open")], journal_head=90300)])
    recover_case("forged empty", stops_at("recover: an empty list taken after accounts were opened stops R8", "R8.prove_owners", want="journal head"),
                 lists=[owners_doc([], journal_head=90300)])

    def empty_then(c, rc, out, err):
        claim("recover: an empty list taken before any account was opened passes, every account unlisted",
              rc == 0 and len(re.findall(r"^unlisted ", out, re.M)) == 3, f"{rc} {err[-300:]} {out[-300:]}")
    recover_case("empty at the time", empty_then, lists=[owners_doc([], journal_head=1)])
    recover_case("older disagrees", stops_at("recover: an older list in the lock window that names another owner stops R8", "R8.prove_owners"),
                 lists=[owners_doc(changed, journal_head=50), owners_doc(LISTED, journal_head=90300)])
    recover_case("no list no waiver", stops_at("recover: no owners list and no signed waiver stops R8", "R8.prove_owners", want="no-owners-list"), lists=[])

    def waived(c, rc, out, err):
        claim("recover: no owners list with R2's signed waiver passes R8 and names the approvers",
              rc == 0 and re.search(r"^PASS owners: no list existed; waived by fbx-operator-1 and fbx-operator-2", out, re.M), f"{rc} {err[-300:]} {out[-300:]}")
    recover_case("waived", waived, lists=[], waiver={"statement": "fbx-recovery-approval-1 recovery=rid gate=no-owners-list", "principals": ["fbx-operator-1", "fbx-operator-2"]})

    def resume(rig):
        name = "recover: a run after a stopped step is refused; retry names it and runs from there, skipping the steps that passed"
        c = Recover(rig)
        rig.put("in-recovery", "t")
        rc1, _, _ = c.run("run", extra={"FBX_RECOVERY_PROMOTE_S": "1"})
        rig.put("in-recovery", "f")
        rc2, _, err2 = c.run("run")
        log2 = rig.log()
        rc3, _, err3 = c.run("retry", "R5.postgres", "waited for the archive recovery to end")
        retried = [l for l in c.steps() if l.get("event") == "retry"]
        claim(name, rc1 != 0 and rc2 != 0 and "R5.postgres" in err2 and "up -d" not in log2 and rc3 == 0 and rig.text("restores") == "1"
              and all(c.last(s) == "pass" for s in STEPS) and retried and retried[0].get("note") == "waited for the archive recovery to end",
              f"{rc1} {rc2} {rc3}, {err2[-200:]}, {err3[-300:]}")
        rc4, _, err4 = c.run("retry", "R4.restore_database", "again")
        claim("recover: a step that passed cannot be retried", rc4 != 0 and "pgbackrest" not in rig.log(), f"{rc4} {err4[-200:]}")
    case("resume", resume)

    def retry_early(rig):
        c = Recover(rig)
        rig.touch("restore-silent")
        c.run("run")
        rc, _, err = c.run("retry", "R6.catch_up", "skip ahead")
        claim("recover: a retry of a step whose predecessor has not passed is refused", rc != 0 and "R4.restore_database has not passed" in err and "restore check" not in rig.log(), f"{rc} {err[-200:]}")
    case("retry early", retry_early)

    def swapped_volume(rig):
        c = Recover(rig)
        rig.put("in-recovery", "t")
        c.run("run", extra={"FBX_RECOVERY_PROMOTE_S": "1"})
        rig.put("in-recovery", "f")
        rig.put("volume", "2026-12-23T05:00:00Z")
        rc, _, err = c.run("retry", "R5.postgres", "a volume was swapped")
        claim("recover: a database volume that is not the one R4 restored is refused at the next step", rc != 0 and "volume" in err and c.last("R6.catch_up") is None,
              f"{rc} {err[-300:]}")
    case("swapped volume", swapped_volume)

    def interrupted(rig):
        c = Recover(rig)
        rig.touch("restore-silent")
        c.run("run")
        record = c.dir / "rid" / "steps.jsonl"
        lines = [l for l in record.read_text().splitlines() if not ('"R4.restore_database"' in l and '"stop"' in l)]
        record.write_text("\n".join(lines) + "\n")
        rc, _, err = c.run("run")
        claim("recover: a step that began and never ended is refused until retried", rc != 0 and "pgbackrest" not in rig.log() and "never ended" in err, f"{rc} {err[-300:]}")
    case("interrupted", interrupted)

    def torn(rig):
        c = Recover(rig)
        rig.put("in-recovery", "t")
        c.run("run", extra={"FBX_RECOVERY_PROMOTE_S": "1"})
        record = c.dir / "rid" / "steps.jsonl"
        text = record.read_text()
        record.write_text(text + '{"recovery": "rid", "step": "R5.pos')
        rs, out_s, err_s = c.run("status")
        rc, _, err = c.run("run")
        rig.put("in-recovery", "f")
        rr, _, err_r = c.run("retry", "R5.postgres", "the record was cut off at a power loss")
        claim("recover: a cut-off last line in the record is reported, refuses a plain run, and a retry keeps it and goes on",
              rs == 0 and "cut off" in out_s and rc != 0 and "cut off" in err and rr == 0 and '{"recovery": "rid", "step": "R5.pos' in record.read_text(),
              f"{rs} {out_s[-200:]} / {rc} {err[-200:]} / {rr} {err_r[-300:]}")
    case("torn", torn)

    def locked(rig):
        c = Recover(rig)
        (c.dir / "rid").mkdir(parents=True, exist_ok=True)
        holder = subprocess.Popen([sys.executable, "-c", "import fcntl, sys, time; f = open(sys.argv[1], 'a'); fcntl.flock(f, fcntl.LOCK_EX); print('held', flush=True); time.sleep(30)",
                                   str(c.dir / "rid" / "lock")], stdout=subprocess.PIPE, text=True)
        holder.stdout.readline()
        try:
            rc, _, err = c.run("run")
        finally:
            holder.kill()
        claim("recover: a second recover.sh while one holds the record's lock is refused", rc != 0 and "pgbackrest" not in rig.log() and "lock" in err, f"{rc} {err[-200:]}")
    case("locked", locked)


def passed_step(c, step):
    found = [l for l in c.steps() if l.get("step") == step and l.get("event") == "pass"]
    return found[-1] if found else {}


def snapshot_tests():
    def control(rig):
        c = Recover(rig)
        rig.put("journal-head", "90300")
        rig.put("identity-rows", "\n".join(f"{a} {i} {s}" for a, i, s in LISTED))
        rc, out, err = rig.run("snapshot-owners.sh", BUCKET, env=c.env())
        key = rig.text("put-key")
        doc = json.loads((rig.fake / "put-object").read_text()) if (rig.fake / "put-object").exists() else {}
        owners = doc.get("owners", [])
        digest = hashlib.sha256(json.dumps(owners, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        lines = rig.log().splitlines()
        head = next((i for i, l in enumerate(lines) if "max(seq)" in l), None)
        rows = next((i for i, l in enumerate(lines) if "FROM account" in l), None)
        put = [l for l in lines if "put-object" in l]
        claim("owners list: the daily list holds every key-store owner, the journal head read before them, its own digest and host, put with a checksum by an image pinned by digest",
              rc == 0 and re.fullmatch(rf"owners/{HOST}-\d{{8}}T\d{{6}}Z\.json", key) and doc.get("host") == HOST and doc.get("journal_head") == 90300
              and head is not None and rows is not None and head < rows and len(owners) == 4 and doc.get("owners_sha256") == digest
              and put and "--checksum-algorithm SHA256" in put[0] and "@sha256:" in rig.text("cli-image"), f"exit {rc}, {key}, {doc}, {err[-300:]}")
    case("snapshot control", control)

    def empty(rig):
        c = Recover(rig)
        rig.put("identity-rows", "")
        rig.put("journal-head", "0")
        rc, out, err = rig.run("snapshot-owners.sh", BUCKET, env=c.env())
        doc = json.loads((rig.fake / "put-object").read_text()) if (rig.fake / "put-object").exists() else {}
        claim("owners list: an empty key store writes an explicit empty list with its journal head, so the daily unit does not fail",
              rc == 0 and doc.get("owners") == [] and doc.get("journal_head") == 0, f"exit {rc}, {doc}, {err[-300:]}")
    case("snapshot empty", empty)

    def unreadable(rig):
        c = Recover(rig)
        rig.touch("identity-unreadable")
        rc, out, err = rig.run("snapshot-owners.sh", BUCKET, env=c.env())
        claim("owners list: an unreadable identity database writes no list", rc != 0 and not (rig.fake / "put-object").exists() and "identity" in err, f"{rc} {err[-200:]}")
    case("snapshot unreadable", unreadable)

    def unseal_empty(rig):
        out_dir = rig.tmp / "unsealed"
        rc, out, err = rig.run("unseal-secrets.sh", BUCKET, "newest", str(rig.tmp / "identity"), str(out_dir))
        claim("unseal: newest on an empty prefix says there is no sealed copy (the real CLI fails sort_by on an empty listing), with a pinned CLI image",
              rc != 0 and "no sealed secrets" in err and "@sha256:" in rig.text("cli-image"), f"{rc} {err[-300:]}")
    case("unseal empty", unseal_empty)


class Signers:
    def __init__(self, rig):
        self.rig = rig
        self.keys = rig.tmp / "keys"
        self.keys.mkdir(exist_ok=True)
        for k in ("op1", "op2", "op3"):
            if not (self.keys / k).exists():
                subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", k, "-f", str(self.keys / k)], check=True)
        self.steps = rig.tmp / "steps.jsonl"

    def pub(self, k):
        return " ".join((self.keys / f"{k}.pub").read_text().split()[:2])

    def signers(self, lines, commit=True):
        (self.rig.recovery / "allowed_signers").write_text("".join(l + "\n" for l in lines))
        if commit:
            self.rig.commit_repo()
            _retarget(self.rig)

    def line(self, principal, k, options='namespaces="fbx-recovery"'):
        return f"{principal} {options} {self.pub(k)}"

    def statement(self, gate, steps=True):
        rc, out, err = self.rig.run("verify-approvals.sh", "rid", gate, *(("--steps", str(self.steps)) if steps and gate != "no-owners-list" else ()), "--print")
        if rc != 0:
            raise RuntimeError(f"--print refused: {err[-300:]}")
        return out

    def sign(self, k, text, name):
        f = self.rig.tmp / f"{name}.txt"
        f.write_text(text)
        subprocess.run(["ssh-keygen", "-q", "-Y", "sign", "-f", str(self.keys / k), "-n", "fbx-recovery", str(f)], check=True)
        out = self.rig.tmp / name
        shutil.move(str(f) + ".sig", out)
        return str(out)

    def verify(self, gate, *sigs, steps=True):
        return self.rig.run("verify-approvals.sh", "rid", gate, *(("--steps", str(self.steps)) if steps else ()), *sigs)


def recovery_record(rig, commit, h_archive="4074aaaa:91778:abcd", lists=1):
    lines = [
        {"recovery": "rid", "step": "R1", "event": "pass", "time": "2026-12-23T01:00:05Z", "old_instance": OLD, "old_host": HOST, "fence": FENCE_TIME,
         "owners_lists": str(lists), "owners_evidence": "e" * 64, "seal": SEAL},
        {"recovery": "rid", "step": "R2", "event": "begin", "time": "2026-12-23T01:10:00Z", "commit": commit, "phase": "production"},
        {"recovery": "rid", "step": "R2", "event": "pass", "time": "2026-12-23T01:20:00Z", "commit": commit, "new_instance": NEW, "old_instance": OLD},
    ]
    (rig.config / "recovery-rid.jsonl").write_text("".join(json.dumps(l, separators=(",", ":")) + "\n" for l in lines))
    ev = rig.config / "recovery-rid"
    ev.mkdir(exist_ok=True)
    (ev / "R1-owners.json").write_text(json.dumps({"lists": []}))
    _rewrite_r1(rig, owners_evidence=hashlib.sha256((ev / "R1-owners.json").read_bytes()).hexdigest())
    steps = [{"recovery": "rid", "step": s, "event": "pass", "time": "2026-12-23T02:00:00Z", **({"h_archive": h_archive} if s == "R6.catch_up" else {})}
             for s in STEPS]
    return "".join(json.dumps(l) + "\n" for l in steps)


def approval_case(name, body):
    def run(rig):
        s = Signers(rig)
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op2")])
        s.steps.write_text(recovery_record(rig, rig.commit))
        body(s)
    case(name, run)


def refused_approval(name, sigs_of, want, gate="r11-reopen", prepare=None):
    def body(s):
        if prepare:
            prepare(s)
        sigs = sigs_of(s)
        rc, out, err = s.verify(gate, *sigs)
        claim(name, rc != 0 and not re.search(r"^PASS", out, re.M) and re.search(want, err), f"exit {rc}, {out[-200:]}, {err[-400:]}")
    approval_case(name, body)


def approval_tests():
    def control(s):
        st = s.statement("r11-reopen")
        rc, out, err = s.verify("r11-reopen", s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig"))
        fields = dict(f.split("=", 1) for f in st.split()[1:])
        claim("approvals: the R11 statement names the recovery, gate, hosts, commit, journal head and evidence digest, and two listed keys over it pass",
              rc == 0 and "fbx-operator-1" in out and "fbx-operator-2" in out and fields.get("recovery") == "rid" and fields.get("gate") == "r11-reopen"
              and fields.get("old") == OLD and fields.get("new") == NEW and fields.get("commit") == s.rig.commit and fields.get("head") == "4074aaaa:91778:abcd"
              and fields.get("evidence") == hashlib.sha256(s.steps.read_bytes()).hexdigest() and st.count("\n") == 1,
              f"exit {rc}, {st!r}, {out[-200:]} {err[-300:]}")
    approval_case("approvals control", control)

    def old_statement(s):
        st = s.statement("r11-reopen").replace("recovery=rid", "recovery=r20261101")
        return [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
    refused_approval("approvals: signatures over another recovery's statement are refused", old_statement, "a.sig")

    def r9_for_r11(s):
        st = s.statement("r9-signoff")
        return [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
    refused_approval("approvals: R9 sign-off signatures do not pass R11", r9_for_r11, "a.sig")

    def rehearsal(s):
        st = s.statement("r11-reopen")
        sigs = [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
        s.steps.write_text(recovery_record(s.rig, s.rig.commit, h_archive="9999bbbb:137148:ffff"))
        return sigs
    refused_approval("approvals: signatures over a statement with another journal head are refused", rehearsal, "a.sig")

    def stopped(s):
        text = s.steps.read_text() + json.dumps({"recovery": "rid", "step": "R8.prove_owners", "event": "stop", "time": "x"}) + "\n"
        s.steps.write_text(text)
        return ["x", "y"]
    refused_approval("approvals: a steps record whose last R8 event is a stop is refused", stopped, "R8")
    refused_approval("approvals: one signature is refused", lambda s: [s.sign("op1", s.statement("r11-reopen"), "a.sig")], "usage|two signatures")
    refused_approval("approvals: two signatures by one key are refused",
                     lambda s: [s.sign("op1", s.statement("r11-reopen"), "a.sig"), s.sign("op1", s.statement("r11-reopen"), "b.sig")], "one key")

    def two_principals(s):
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op1")])
        s.steps.write_text(recovery_record(s.rig, s.rig.commit))
        st = s.statement("r11-reopen")
        return [s.sign("op1", st, "a.sig"), s.sign("op1", st, "b.sig")]
    refused_approval("approvals: one key listed under two principals is refused", two_principals, "listed twice")

    def dup_principal(s):
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-1", "op2")])
        s.steps.write_text(recovery_record(s.rig, s.rig.commit))
        st = s.statement("r11-reopen")
        return [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
    refused_approval("approvals: one principal listed with two keys is refused", dup_principal, "principal")

    def expired(s):
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op2", 'namespaces="fbx-recovery",valid-before="20200101"')])
        s.steps.write_text(recovery_record(s.rig, s.rig.commit))
        st = s.statement("r11-reopen")
        return [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
    refused_approval("approvals: an expired key is refused", expired, "expired|b.sig")
    refused_approval("approvals: a key that is not listed is refused",
                     lambda s: [s.sign("op1", s.statement("r11-reopen"), "a.sig"), s.sign("op3", s.statement("r11-reopen"), "b.sig")], "b.sig")

    def ca(s):
        s.signers([s.line("fbx-operator-1", "op1", 'cert-authority,namespaces="fbx-recovery"'), s.line("fbx-operator-2", "op2")])
        st = s.statement("r11-reopen")
        return [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
    refused_approval("approvals: a cert-authority line is refused", ca, "cert-authority|option")

    def wildcard(s):
        s.signers([s.line("*", "op1"), s.line("fbx-operator-2", "op2")])
        st = s.statement("r11-reopen")
        return [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
    refused_approval("approvals: a wildcard principal is refused", wildcard, "principal")

    def unrestricted(s):
        s.signers([s.line("fbx-operator-1", "op1", 'valid-before="20991231"'), s.line("fbx-operator-2", "op2")])
        st = s.statement("r11-reopen")
        return [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
    refused_approval("approvals: a signers line without the fbx-recovery namespace is refused", unrestricted, "namespaces")

    def uncommitted(s):
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op2"), s.line("fbx-operator-3", "op3")], commit=False)
        st = "x"
        return [s.sign("op1", st, "a.sig"), s.sign("op3", st, "b.sig")]
    refused_approval("approvals: a signers line that is not committed is refused (the tree must be clean)", uncommitted, "changes|clean")

    def other_commit(s):
        (s.rig.repo / "later.txt").write_text("x\n")
        s.rig.commit_repo()
        return ["x", "y"]
    refused_approval("approvals: a checkout at another commit than R2's is refused", other_commit, "commit")

    def committed_empty(s):
        shutil.copy(RECOVERY / "allowed_signers", s.rig.recovery / "allowed_signers")
        s.rig.commit_repo()
        _retarget(s.rig)
        return ["x", "y"]
    refused_approval("approvals: the committed signers file lists no key, so nothing is approved until the owner adds two", committed_empty, "0 keys")
    text = (RECOVERY / "allowed_signers").read_text() if (RECOVERY / "allowed_signers").is_file() else None
    claim("approvals: the committed signers file holds no key", text is not None and "ssh-" not in text and "ecdsa" not in text, f"{text!r}")

    def no_list_gate(s):
        recovery_record(s.rig, s.rig.commit, lists=0)
        st = s.statement("no-owners-list")
        rc, out, err = s.verify("no-owners-list", s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig"), steps=False)
        recovery_record(s.rig, s.rig.commit, lists=1)
        rc2, _, err2 = s.verify("no-owners-list", s.sign("op1", st, "c.sig"), s.sign("op2", st, "d.sig"), steps=False)
        claim("approvals: the no-owners-list statement passes only when R1 found no list", rc == 0 and rc2 != 0 and "gate=no-owners-list" in st,
              f"{rc} {err[-200:]} / {rc2} {err2[-200:]}")
    approval_case("no list gate", no_list_gate)


def documents_tests():
    runbook = RUNBOOK.read_text()
    section = runbook[runbook.index("## Recovery (plan 1zp)"):]
    plan_text = PLAN.read_text()
    claim("documents: the runbook and the plan name one signers file, deploy/recovery/allowed_signers",
          "recovery-allowed-signers" not in runbook and "recovery-allowed-signers" not in plan_text.split("## 19.")[0]
          and "deploy/recovery/verify-approvals.sh" in section, "a second signers path or no verify-approvals.sh in R11")
    claim("documents: the runbook's recovery runs the scripts, not the hand-typed fence, plan and stop lines",
          all(s in section for s in ("deploy/recovery/fence.sh", "deploy/recovery/new-host.sh", "/opt/fbx/deploy/recovery/recover.sh"))
          and "arn:aws:ec2:us-east-1:688090942172" not in section and "-replace=aws_instance.exchange" not in section, "hand-run R1 or R2")
    decide = section[section.index("### Decide which disaster it is"):section.index("### The steps")]
    claim("documents: a suspected compromise is a stop line in deciding the disaster", "--compromise-suspected" in decide and "Stop" in decide, decide[-300:])
    claim("documents: the plan's section 19 has its review round 1 table", "### 19.7 Review round 1" in plan_text, "no table")
    claim("documents: R14 does not boot the old host to disable its unit", "disable --now fbx-pilot" not in " ".join(section[section.index("**R14."):].split()), "R14 boots it")
    empty_listing = [p.name for p in sorted(RECOVERY.iterdir()) if p.is_file() and "sort_by(Contents," in p.read_text()] if RECOVERY.is_dir() else ["missing"]
    claim("documents: no recovery script sorts a listing that can be empty without a default", not empty_listing, f"{empty_listing}")


fence_tests()
new_host_tests()
recover_tests()
snapshot_tests()
approval_tests()
documents_tests()
if failures:
    sys.exit(f"{len(failures)} failed")
print("PASS: every recovery script passes its valid control and refuses every planted failure")
