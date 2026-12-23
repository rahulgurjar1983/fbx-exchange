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
FENCE_TIME = "2026-12-23T01:00:01Z"
JOURNAL = "ab" * 32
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
                          "BlockDeviceMappings": [{"DeviceName": "/dev/xvda", "Ebs": {"VolumeId": "vol-0f49e2f92bc205a60"}}]})
            if not has("disassociated"):
                found["IamInstanceProfile"] = {"Arn": f"arn:aws:iam::{read('account')}:instance-profile/{read('profile')}"}
        return found
    if iid == read("new-instance") and (has("new-created") or has("orphan")):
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
    if op == "ec2 describe-instances" and "--filters" in args:
        found = [i for i in (instance(read("instance-id")), instance(read("new-instance"))) if i and i["State"]["Name"] in ("pending", "running")]
        print(json.dumps({"Reservations": [{"Instances": found}] if found else []}))
    elif op == "ec2 describe-addresses":
        moved = has("new-created") and not has("eip-not-moved")
        address = {"PublicIp": opt("--public-ips"), "AllocationId": "eipalloc-0abc"}
        holder = read("new-instance") if moved else ("" if read("state") in ("terminated", "shutting-down") or has("gone") else read("instance-id"))
        if holder:
            address.update({"InstanceId": holder, "AssociationId": "eipassoc-0x"})
        print(json.dumps({"Addresses": [address]}))
    elif op == "ec2 describe-instances":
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
    elif op == "iam list-role-policies":
        names = ["writer"] + (["recovery-fence"] if (F / f"policy-{opt('--role-name')}").exists() else [])
        print(json.dumps({"PolicyNames": names}))
    elif op == "iam get-role-policy" and opt("--policy-name") == "writer":
        size = int(read(f"other-policy-size-{opt('--role-name')}", "2500"))
        doc = {"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Action": "s3:PutObject", "Resource": "arn:aws:s3:::" + "x" * max(0, size - 100)}]}
        print(json.dumps({"RoleName": opt("--role-name"), "PolicyName": "writer", "PolicyDocument": doc}))
    elif op == "iam get-role-policy":
        p = F / f"policy-{opt('--role-name')}"
        if not p.exists():
            denied("NoSuchEntity", "GetRolePolicy", "The role policy cannot be found.")
        doc = json.loads(p.read_text())
        if has("policy-mangled"):
            doc["Statement"] = doc["Statement"][:1]
        print(json.dumps({"RoleName": opt("--role-name"), "PolicyName": opt("--policy-name"), "PolicyDocument": doc}))
    elif op == "s3 cp":
        rest, i = [], 2
        while i < len(args):
            if args[i] in ("--region", "--checksum-algorithm"):
                i += 2
                continue
            if not args[i].startswith("--"):
                rest.append(args[i])
            i += 1
        src, dst = rest
        s3path = lambda url: F / "s3" / url[len("s3://"):]
        if dst.startswith("s3://"):
            target = s3path(dst)
            if Path(src).is_dir():
                with open(F / "uploaded", "a") as up:
                    for f in sorted(Path(src).rglob("*")):
                        if f.is_file():
                            up.write(f"{f.relative_to(src)}\n")
                shutil.copytree(src, target, dirs_exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(src, target)
        else:
            source = s3path(src)
            if not source.exists():
                fail(f"fatal error: An error occurred (404) when calling the HeadObject operation: Key \"{src}\" does not exist", 1)
            shutil.copytree(source, dst, dirs_exist_ok=True) if source.is_dir() else shutil.copy(source, dst)
            if has("s3-corrupt"):
                for f in sorted(Path(dst).rglob("*.jsonl")):
                    f.write_text(f.read_text() + "\n")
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
        if has("state-error"):
            fail("Error: Failed to load state: AccessDenied: Access Denied", 1)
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
        if has("fail-plan"):
            sys.exit(1)
        (Path(os.environ["FBX_PILOT_CONFIG"]) / "pilot.plan").write_text(read("plan.json"))
    elif args[:2] == ["show", "-json"] and len(args) == 3:
        print(Path(args[2]).read_text().strip())
        if has("swap-saved"):
            (Path(os.environ["FBX_PILOT_CONFIG"]) / "pilot.plan").write_text(read("plan2.json"))
    elif args[:1] == ["apply"] and len(args) == 2:
        if has("fail-apply"):
            sys.exit(1)
        (F / "applied-plan").write_text(hashlib.sha256(Path(args[1]).read_bytes()).hexdigest() + " " + args[1])
        (F / "applies").write_text(str(int(read("applies", "0")) + 1))
        from datetime import datetime, timezone
        (F / "new-launch").write_text(datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S+00:00"))
        if has("orphan-apply"):
            (F / "orphan-apply").unlink()
            (F / "orphan").touch()
            sys.exit(1)
        (F / "new-created").touch()
        (F / "tf-instance").write_text(read("new-instance"))
        (F / "state-id").write_text(read("new-instance"))
        (F / "state-removed").unlink(missing_ok=True)
        if has("partial-apply"):
            (F / "partial-apply").unlink()
            (F / "eip-not-moved").touch()
            sys.exit(1)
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
        time.sleep(float(read("probe-sleep", "0")))
        print(read("in-recovery", "f"))
    elif "seq = 1" in sql:
        if "encode(hash, 'hex')" not in sql:
            fail(f"fake psql: the launch is read as encode(hash, 'hex'): {sql}", 2)
        print(read("journal-launch", "ab" * 32))
    elif "max(seq)" in sql:
        time.sleep(float(read("cut-sleep", "0")))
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
        git(self.repo, "update-ref", "refs/remotes/origin/main", self.commit)
        return self.commit

    def commit_local(self):
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "--allow-empty", "-m", "local only")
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


def owners_doc(rows, journal_head=90103, host=HOST, journal=JOURNAL):
    owners = sorted(({"account": a, "identity": i, "state": s} for a, i, s in rows), key=lambda o: (o["account"], o["identity"]))
    digest = hashlib.sha256(json.dumps(owners, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
    return {"format": "fbx-owners-3", "host": host, "journal": journal, "taken_at": "2026-12-22T04:00:00Z", "journal_head": journal_head,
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


def incident_sigs(rig, rid, after, instance):
    s = Signers(rig)
    if "ssh-ed25519" not in (rig.recovery / "allowed_signers").read_text():
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op2")])
    rc, st, err = rig.run("verify-approvals.sh", rid, "new-incident", "--after", after, "--instance", instance, "--print")
    if rc != 0:
        raise RuntimeError(f"new-incident --print refused: {err[-300:]}")
    return [s.sign("op1", st, f"{rid}-a.sig"), s.sign("op2", st, f"{rid}-b.sig")]


def copied(rig, rid="rid"):
    return rig.fake / "s3" / BUCKET / "recoveries" / rid


def sessions_time(rig, rid="rid", role="fbx-pilot-writer"):
    doc = rig.policy(role) or {}
    found = [s for s in doc.get("Statement", []) if s.get("Sid", "").startswith(sid(rid, "Sessions"))]
    return found[0]["Condition"]["DateLessThan"]["aws:TokenIssueTime"] if found else None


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
        claim("fence: the fence time is the second after AWS's clock (the Date of an STS answer), so credentials issued in that second are denied too",
              rec.get("fence") == FENCE_TIME and rec.get("fence_clock") == "aws-date+1s" and "sts.us-east-1.amazonaws.com" in log, f"{rec}")
        ec2 = [l for l in log.splitlines() if l.startswith("aws ec2 ")]
        claim("fence: every EC2 call names us-east-1 although AWS_REGION is us-west-2", ec2 and all("--region us-east-1" in l for l in ec2), "\n".join(ec2))
        claim("fence: the instance profile's role is resolved and is one of the fenced writer roles",
              "aws iam get-instance-profile --instance-profile-name fbx-pilot-writer" in log, log[-500:])
        lines = log.splitlines()
        sized = [i for i, l in enumerate(lines) if "list-role-policies" in l]
        puts = [i for i, l in enumerate(lines) if "put-role-policy" in l]
        claim("fence: both roles' inline policy sizes are read before either role is written", len(sized) == 2 and puts and max(sized) < min(puts), f"{sized} {puts}")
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

    def record_copied(rig):
        rc, out, err = fence(rig)
        remote = copied(rig)
        puts = [l.split()[4] for l in rig.log().splitlines() if "put-role-policy" in l]
        claim("fence: the record and its folder are copied to recoveries/<id>/ in the backup bucket with the operator's credentials, after the pass",
              rc == 0 and (remote / "recovery-rid.jsonl").is_file() and (remote / "recovery-rid.jsonl").read_text() == (rig.config / "recovery-rid.jsonl").read_text()
              and (remote / "recovery-rid" / "R1-owners.json").is_file(), f"{rc} {err[-300:]}")
        claim("fence: the role the old host's profile resolves to is written first", puts == ["fbx-pilot-writer", "fbx-pilot-cert-writer"], f"{puts}")
        lines = rig.log().splitlines()
        first_copy = next((i for i, l in enumerate(lines) if l.startswith("aws s3 cp")), None)
        last_put = max((i for i, l in enumerate(lines) if "put-role-policy" in l), default=None)
        uploads = [l for l in lines if l.startswith("aws s3 cp")]
        claim("fence: the first copy of the record is made after the deny is written, so a slow S3 never delays the fence",
              first_copy is not None and last_put is not None and first_copy > last_put, f"{first_copy} {last_put}")
        claim("fence: every upload names its checksum algorithm (SHA256), as Object Lock needs from older CLIs",
              uploads and all("--checksum-algorithm SHA256" in l for l in uploads), "\n".join(uploads))
    case("record copied", record_copied)

    def rebuilt_begin(rig):
        rig.touch("never-stops")
        rc1, _, _ = fence(rig)
        begin = next(l for l in rig.record() if l.get("step") == "R1" and l.get("event") == "begin")
        shutil.rmtree(rig.config / "recovery-rid")
        (rig.config / "recovery-rid.jsonl").unlink()
        shutil.rmtree(copied(rig))
        rebuilt = {k: begin[k] for k in ("recovery", "step", "event", "time", "disaster", "old_instance", "old_host", "state", "image_id", "profile", "volume", "compromise", "after")}
        (rig.config / "recovery-rid.jsonl").write_text(json.dumps(rebuilt, separators=(",", ":")) + "\n")
        rig.drop("never-stops")
        rig.put("state", "stopped")
        rig.put("aws-date", "Wed, 23 Dec 2026 02:00:00 GMT")
        rc2, _, err2 = fence(rig)
        claim("fence: a record lost with no copy, rebuilt as the runbook says (the R1 begin line only), lets R1 run and write its own pass, keeping the policy's cutoff",
              rc1 != 0 and rc2 == 0 and "pass" in events(rig.record(), "R1") and sessions_time(rig) == FENCE_TIME, f"{rc1} / {rc2} {err2[-300:]}")
    case("rebuilt begin", rebuilt_begin)

    def cert_first(rig):
        rig.put("profile", "fbx-pilot-cert-writer")
        rc, out, err = fence(rig)
        puts = [l.split()[4] for l in rig.log().splitlines() if "put-role-policy" in l]
        claim("fence: a certification host's role is written first", rc == 0 and puts == ["fbx-pilot-cert-writer", "fbx-pilot-writer"], f"{rc} {puts} {err[-200:]}")
    case("cert first", cert_first)

    def copy_failed(rig):
        rig.touch("fail-cp")
        rc, out, err = fence(rig)
        claim("fence: a record copy that fails does not stop the fence; it is recorded and printed last",
              rc == 0 and rig.policy() and "mirror_failed" in events(rig.record(), "R1") and "NOT COPIED" in out.strip().splitlines()[-1], f"{rc} {out[-300:]} {err[-200:]}")
    case("copy failed", copy_failed)

    def lost_record(rig):
        rig.touch("never-stops")
        rc1, _, _ = fence(rig)
        shutil.rmtree(rig.config / "recovery-rid")
        (rig.config / "recovery-rid.jsonl").unlink()
        rig.drop("never-stops")
        rig.put("state", "stopped")
        rc2, _, err2 = fence(rig)
        shutil.copytree(copied(rig), rig.config, dirs_exist_ok=True)
        rc3, _, err3 = fence(rig)
        claim("fence: a machine that lost the record is told where its copy is and the command that fetches it; with the copy in place R1 goes on",
              rc1 != 0 and rc2 != 0 and "started elsewhere" in err2 and f"s3://{BUCKET}/recoveries/rid" in err2 and "aws s3 cp --recursive" in err2
              and rc3 == 0 and sessions_time(rig) == FENCE_TIME, f"{rc1} / {rc2} {err2[-300:]} / {rc3} {err3[-300:]}")
    case("lost record", lost_record)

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
    refused("fence: a gone instance id that is not Terraform's exchange instance (a typo) is refused before any write",
            lambda r: r.put("instance-id", "i-0aaaaaaaaaaaaaaaa"), "Terraform", args=("--instance", "i-0abcabcabcabcabc0", "--host", HOST))

    def no_state(rig):
        rig.put("instance-id", "i-0aaaaaaaaaaaaaaaa")
        rig.touch("state-error")
    refused("fence: a gone instance with no readable Terraform state is refused before any write", no_state, "Terraform", args=("--instance", OLD, "--host", HOST))

    def too_big(rig):
        rig.put("other-policy-size-fbx-pilot-writer", "10100")
    refused("fence: a fence that would take a role past IAM's 10,240-character inline policy limit is refused before either role is written", too_big, "10240|10,240")

    def terminated(rig):
        rig.put("state", "terminated")
        seed_owners(rig)
        rc, out, err = fence(rig, "--host", HOST)
        log = rig.log()
        claim("fence: a terminated instance (the real shape: no DNS name, volume or profile) still gets both denies and passes",
              rc == 0 and rig.policy() and sessions_time(rig) and "stop-instances" not in log and "disassociate" not in log
              and passed(rig.record(), "R1").get("state") == "terminated", f"exit {rc}, {err[-400:]}")
    case("terminated", terminated)

    def gone(rig):
        rig.put("instance-id", "i-0aaaaaaaaaaaaaaaa")
        rig.touch("gone")
        rc, out, err = fence(rig, "--instance", OLD, "--host", HOST)
        rec = passed(rig.record(), "R1")
        claim("fence: an instance gone from describe-instances, proven to be Terraform's exchange instance, gets both denies and the record says it is gone",
              rc == 0 and rig.policy() and rec.get("state") == "gone" and rec.get("image_id") == "" and "stop-instances" not in rig.log()
              and "state show -no-color aws_instance.exchange" in rig.log(), f"exit {rc}, {err[-400:]}, {rec}")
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

    def rerun(name, plant, fix):
        def body(rig):
            plant(rig)
            rc1, _, _ = fence(rig)
            first = sessions_time(rig) or sessions_time(rig, role="fbx-pilot-cert-writer")
            fix(rig)
            rig.put("aws-date", "Wed, 23 Dec 2026 01:20:00 GMT")
            rc2, _, err2 = fence(rig)
            claim(name, rc1 != 0 and rc2 == 0 and first == FENCE_TIME and sessions_time(rig) == FENCE_TIME
                  and sessions_time(rig, role="fbx-pilot-cert-writer") == FENCE_TIME and "pass" in events(rig.record(), "R1"),
                  f"{rc1} {rc2} {first} {sessions_time(rig)} {err2[-400:]}")
        case(name, body)

    def forced(rig):
        rig.drop("never-stops")
        rig.put("state", "stopped")
    rerun("fence: R1 runs again after a stop wait timed out, with the profile already gone, and keeps its first session cutoff",
          lambda r: r.touch("never-stops"), forced)
    rerun("fence: R1 runs again after a read-back mismatch, with the profile already gone, and keeps its first session cutoff",
          lambda r: r.touch("policy-mangled"), lambda r: r.drop("policy-mangled"))

    def compromise(rig):
        rc, out, err = fence(rig, "--compromise-suspected")
        claim("fence: a declared suspected compromise still fences, is recorded and is written into the policy",
              rc == 0 and passed(rig.record(), "R1").get("compromise") == "yes"
              and any(s.get("Sid") == sid("rid", "SessionsCompromised") for s in (rig.policy() or {}).get("Statement", [])), f"exit {rc}, {err[-300:]}")
    case("compromise", compromise)

    def compromise_kept(rig):
        rig.touch("never-stops")
        rc1, _, _ = fence(rig, "--compromise-suspected")
        rig.drop("never-stops")
        rig.put("state", "stopped")
        rc2, _, err2 = fence(rig)
        claim("fence: a re-run without --compromise-suspected cannot drop the compromise the policy holds",
              rc1 != 0 and rc2 == 0 and passed(rig.record(), "R1").get("compromise") == "yes"
              and any(s.get("Sid") == sid("rid", "SessionsCompromised") for s in (rig.policy() or {}).get("Statement", [])), f"{rc1} {rc2} {err2[-300:]}")
    case("compromise kept", compromise_kept)

    def elsewhere(rig):
        rig.touch("never-stops")
        rc1, _, _ = fence(rig)
        (rig.config / "recovery-rid.jsonl").unlink()
        rig.drop("never-stops")
        rig.put("state", "stopped")
        rc2, _, err2 = fence(rig)
        claim("fence: R1 of a recovery whose statements the policy holds but this machine has no record of is refused: started elsewhere",
              rc1 != 0 and rc2 != 0 and not rig.writes() and "started elsewhere" in err2, f"{rc1} {rc2} {err2[-300:]}")
    case("elsewhere", elsewhere)

    def after_r10_elsewhere(rig):
        rc1, _, err1 = fence(rig)
        (rig.config / "recovery-rid.jsonl").unlink()
        rig.put("tf-instance", NEW)
        rig.touch("new-created")
        rig.put("seal", f"{SEAL} secrets/ip-10-0-1-99-20261224T040000Z.tar.age")
        rc2, _, err2 = fence(rig)
        claim("fence: a second R1 from a machine without the record, after the new host serves, is refused and writes nothing",
              rc1 == 0 and rc2 != 0 and not rig.writes() and "started elsewhere" in err2, f"{rc1} {err1[-200:]} / {rc2} {err2[-400:]}")
    case("after r10", after_r10_elsewhere)

    def other_id(rig):
        rc1, _, _ = fence(rig)
        rc2, _, err2 = fence(rig, rid="rid2")
        claim("fence: an R1 under another recovery id while a fence stands is refused and writes nothing",
              rc1 == 0 and rc2 != 0 and not rig.writes() and "rid" in err2, f"{rc1} / {rc2} {err2[-400:]}")
    case("other id", other_id)

    def to_new(rig):
        rig.put("instance-id", NEW)
        rig.put("tf-instance", NEW)
        rig.put("state", "running")
        rig.put("launch-time", "2027-03-01T00:00:00+00:00")
        rig.put("aws-date", "Mon, 01 Mar 2027 10:00:00 GMT")
        rig.drop("disassociated")

    def months_later(rig):
        rc1, _, _ = fence(rig)
        to_new(rig)
        sigs = incident_sigs(rig, "rid2", "rid", NEW)
        rc2, out2, err2 = fence(rig, "--after", "rid", "--approvals", *sigs, rid="rid2")
        statements = rig.policy()["Statement"] if rig.policy() else []
        sids = [s.get("Sid") for s in statements]
        kept = next((s for s in statements if s.get("Sid") == sid("rid", "Instance")), {})
        claim("fence: a second incident months later, with two approvals naming the earlier recovery and the instance, adds its denies and keeps the earlier ones",
              rc1 == 0 and rc2 == 0 and set(sids) == {sid("rid", "Sessions"), sid("rid", "Instance"), sid("rid2", "Sessions"), sid("rid2", "Instance")}
              and kept.get("Condition", {}).get("StringEquals", {}).get("ec2:SourceInstanceARN", "").endswith(OLD)
              and "would add" in out2, f"{rc1} / {rc2} {err2[-400:]} {sids}")
    case("months later", months_later)

    def months_later_unsigned(rig):
        rc1, _, _ = fence(rig)
        to_new(rig)
        rc2, _, err2 = fence(rig, "--after", "rid", rid="rid2")
        claim("fence: --after without the new-incident approvals is refused and writes nothing", rc1 == 0 and rc2 != 0 and not rig.writes() and "new-incident" in err2,
              f"{rc2} {err2[-300:]}")
    case("months later unsigned", months_later_unsigned)

    def months_later_other_instance(rig):
        rc1, _, _ = fence(rig)
        to_new(rig)
        sigs = incident_sigs(rig, "rid2", "rid", "i-0ddddddddddddddd0")
        rc2, _, err2 = fence(rig, "--after", "rid", "--approvals", *sigs, rid="rid2")
        claim("fence: new-incident approvals that name another instance are refused and write nothing", rc1 == 0 and rc2 != 0 and not rig.writes(), f"{rc2} {err2[-300:]}")
    case("months later other instance", months_later_other_instance)

    def vanished_second(rig):
        rc1, _, _ = fence(rig)
        rig.put("instance-id", "i-0aaaaaaaaaaaaaaaa")
        rig.put("tf-instance", NEW)
        rig.put("aws-date", "Mon, 01 Mar 2027 10:00:00 GMT")
        sigs = incident_sigs(rig, "rid2", "rid", NEW)
        rc2, _, err2 = fence(rig, "--instance", NEW, "--host", "ip-10-0-1-99", "--after", "rid", "--approvals", *sigs, rid="rid2")
        claim("fence: in a second incident a vanished host that is Terraform's exchange instance is fenced with --after and the approvals",
              rc1 == 0 and rc2 == 0 and sessions_time(rig, "rid2") == "2027-03-01T10:00:01Z", f"{rc2} {err2[-300:]}")
    case("vanished second", vanished_second)

    def after_unknown(rig):
        rc1, _, _ = fence(rig)
        rc2, _, err2 = fence(rig, "--after", "rid9", rid="rid2")
        claim("fence: --after naming a recovery that wrote no fence is refused and writes nothing", rc1 == 0 and rc2 != 0 and not rig.writes(), f"{rc2} {err2[-300:]}")
    case("after unknown", after_unknown)

    def after_old(rig):
        rc1, _, _ = fence(rig)
        rig.put("state", "running")
        rig.drop("disassociated")
        sigs = incident_sigs(rig, "rid2", "rid", OLD)
        rc2, _, err2 = fence(rig, "--after", "rid", "--approvals", *sigs, rid="rid2")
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


def plan(*extra, eip_after=None, eip_unknown=None, instance_after=None, outputs=None, ami=AMI, eip_refs=None, drop=(), eip_before=None):
    after = eip_after if eip_after is not None else {k: v for k, v in EIP_BEFORE.items()
                                                     if k not in ("instance", "association_id", "network_interface", "private_ip", "private_dns")}
    changes = [
        {"address": "aws_instance.exchange", "mode": "managed", "type": "aws_instance", "name": "exchange",
         "change": {"actions": ["create"], "before": None,
                    "after": instance_after or {"ami": AMI, "iam_instance_profile": "fbx-pilot-writer", "tags": {"Name": "fbx-pilot-exchange"}},
                    "after_unknown": {"id": True}}},
        {"address": "aws_eip.exchange", "mode": "managed", "type": "aws_eip", "name": "exchange",
         "change": {"actions": ["update"], "before": eip_before or EIP_BEFORE, "after": after,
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


def applied(calls):
    return any(c.startswith("apply") for c in calls)


PLAN_COPY = "recovery-rid/R2-plan.tfplan"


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
        copy = rig.config / PLAN_COPY
        claim("new host: a valid R2 checks the AMI, records and removes the state entry, checks a private copy of the plan, applies that copy and plays with the stack stopped",
              rc == 0 and images is not None and removed is not None and images < removed
              and calls[:6] == ["state show -no-color aws_instance.exchange", "state rm aws_instance.exchange", f"plan -var exchange_ami={AMI}",
                                f"show -json {copy}", f"apply {copy}", "output -raw exchange_instance_id"]
              and len(plays) == 2 and all(p.startswith(f"pilot-play.sh {rig.commit} stack_running=false") for p in plays)
              and rec.get("new_instance") == NEW, f"exit {rc}, calls {calls}, plays {plays}, {err[-500:]}")
        planned = [l for l in rig.record() if l.get("step") == "R2" and l.get("event") == "planned"]
        claim("new host: the plan copy is owner-only, and the bytes applied are the bytes checked, by digest",
              copy.is_file() and (copy.stat().st_mode & 0o777) == 0o600 and planned
              and rig.text("applied-plan").split()[0] == planned[-1].get("plan_sha256") == hashlib.sha256(copy.read_bytes()).hexdigest(),
              f"{rig.text('applied-plan')} {planned}")
        address = next((i for i, l in enumerate(lines) if "describe-addresses" in l), None)
        claim("new host: the apply counts only once the Elastic IP is seen on the new instance", address is not None and address > next(i for i, l in enumerate(lines) if l.startswith("pilot-tf.sh apply")),
              log[-600:])
        claim("new host: R2 reads this recovery's fence, and its compromise decision, from the policy itself", "iam get-role-policy --role-name fbx-pilot-writer --policy-name recovery-fence" in log, log[:600])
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
            claim(name, rc != 0 and "state rm aws_instance.exchange" not in calls and not applied(calls) and re.search(want, err),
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
            claim(name, rc != 0 and not applied(calls) and any(c.startswith("show -json") for c in calls), f"exit {rc}, {calls}, {err[-400:]}")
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

    not_applied("new host: a plan entry that moves an object (previous_address) is not applied", plan(
        {"address": "aws_s3_bucket.mail", "previous_address": "aws_s3_bucket.old_mail", "mode": "managed", "type": "aws_s3_bucket", "name": "mail",
         "change": {"actions": ["no-op"], "before": {}, "after": {}, "after_unknown": {}}}))
    not_applied("new host: a plan entry that imports an object is not applied", plan(
        {"address": "aws_s3_bucket.mail", "mode": "managed", "type": "aws_s3_bucket", "name": "mail",
         "change": {"actions": ["no-op"], "before": {}, "after": {}, "after_unknown": {}, "importing": {"id": "fbx-mail"}}}))
    not_applied("new host: a running old host's address that is not on it (empty before.instance) is not applied",
                plan(eip_before={**EIP_BEFORE, "instance": "", "association_id": "", "network_interface": "", "private_ip": "", "private_dns": ""}))

    def swapped(n):
        n.rig.put("plan2.json", plan({"address": "aws_s3_bucket.backup", "mode": "managed", "type": "aws_s3_bucket", "name": "backup",
                                       "change": {"actions": ["delete"], "before": {}, "after": None, "after_unknown": {}}}))
        n.rig.touch("swap-saved")
    def swapped_check(n, rc, out, err):
        copy = n.rig.config / PLAN_COPY
        claim("new host: the apply uses the checked copy, so a pilot.plan rewritten after the check is never applied",
              rc == 0 and n.rig.text("applied-plan").split()[1:] == [str(copy)] and "delete" not in copy.read_text(), f"{rc} {n.rig.text('applied-plan')} {err[-300:]}")
    new_host_case("swapped", swapped_check, swapped)

    def partial(rig):
        n = NewHost(rig)
        rig.touch("partial-apply")
        rc1, _, err1 = n.run()
        rc2, _, err2 = n.run()
        claim("new host: an apply that made the instance but did not move the Elastic IP stops for reconciliation, then and on the next run, with no second apply",
              rc1 != 0 and rc2 != 0 and rig.text("applies") == "1" and "applied" not in events(rig.record(), "R2") and "reconcil" in err2, f"{rc1} {err1[-200:]} / {rc2} {err2[-300:]}")
    case("partial apply", partial)

    def orphan(rig):
        n = NewHost(rig)
        rig.touch("orphan-apply")
        rc1, _, _ = n.run()
        rc2, _, err2 = n.run()
        marks = [l for l in rig.record() if l.get("step") == "R2" and l.get("event") == "applying"]
        claim("new host: an apply that made an instance Terraform did not record stops for reconciliation, with no second apply",
              rc1 != 0 and rc2 != 0 and rig.text("applies") == "1" and NEW in err2 and "reconcil" in err2, f"{rc1} / {rc2} {err2[-300:]}")
        claim("new host: the stray stop asks whose the instance is and offers nothing to terminate, and its mark is AWS's clock",
              "whose" in err2 and "terminat" not in err2 and marks and marks[-1].get("aws_time") == "2026-12-23T01:00:00Z", f"{err2[-300:]} {marks}")
    case("orphan apply", orphan)

    def state_error(rig):
        n = NewHost(rig)
        rig.touch("crash-after-rm")
        rc1, _, _ = n.run()
        rig.touch("state-error")
        rc2, _, err2 = n.run()
        claim("new host: a state read that fails is not taken as the entry being gone", rc1 != 0 and rc2 != 0 and not applied(tf_calls(rig.log())) and "not proof" in err2,
              f"{rc1} / {rc2} {err2[-300:]}")
    case("state error", state_error)

    def terminated_old(rig):
        rig.put("state", "terminated")
        n = NewHost(rig, fence_args=("--host", HOST))
        rig.put("plan.json", plan(eip_before={**EIP_BEFORE, "instance": "", "association_id": "", "network_interface": "", "private_ip": "", "private_dns": ""}))
        rc, _, err = n.run()
        claim("new host: after a terminated old host (its Elastic IP already disassociated, as EC2 does), the plan with an empty before.instance is applied",
              rc == 0 and passed(rig.record(), "R2").get("new_instance") == NEW, f"{rc} {err[-400:]}")
    case("terminated old", terminated_old)

    def manifest(n):
        listing = n.rig.config / "recovery-rid" / "R1-owners.json"
        doc = json.loads(listing.read_text())
        doc["lists"] = []
        listing.write_text(json.dumps(doc))
    no_change("new host: an owners manifest that is not the one R1 recorded is refused before Terraform", manifest, "R1")

    def forged_list(n):
        evidence = n.rig.config / "recovery-rid"
        listing = evidence / "R1-owners.json"
        doc = json.loads(listing.read_text())
        forged = json.dumps(owners_doc(LISTED[:1]))
        (evidence / doc["lists"][0]["file"]).write_text(forged)
        doc["lists"][0]["sha256"] = hashlib.sha256(forged.encode()).hexdigest()
        listing.write_text(json.dumps(doc, sort_keys=True))
    no_change("new host: a list replaced together with its digest in the manifest is refused before Terraform (the manifest is not R1's)", forged_list, "R1 recorded")

    def elsewhere(n):
        p = n.rig.config / "recovery-rid.jsonl"
        p.write_text("".join(l + "\n" for l in p.read_text().splitlines() if '"step":"R1"' not in l))
    no_change("new host: R2 of a recovery the policy holds but this machine has no R1 record of is refused: started elsewhere", elsewhere, "started elsewhere")

    def policy_compromised(n):
        for role in ("fbx-pilot-cert-writer", "fbx-pilot-writer"):
            p = n.rig.fake / f"policy-{role}"
            p.write_text(p.read_text().replace(sid("rid", "Sessions"), sid("rid", "SessionsCompromised")))
    no_change("new host: a compromise the policy holds is refused even when the local record says none", policy_compromised, "compromise")

    def copy_refused(n):
        n.rig.touch("fail-cp")
    no_change("new host: R2 refuses to start while the record cannot be copied to the backup bucket", copy_refused, "copy")

    def copy_differs(n):
        n.rig.touch("s3-corrupt")
    no_change("new host: R2 refuses to start while the record's copy is not equal by digest", copy_differs, "copy")

    def r2_copied(rig):
        n = NewHost(rig)
        rc, _, err = n.run()
        remote = copied(rig) / "recovery-rid.jsonl"
        uploaded = rig.text("uploaded").splitlines()
        stored = [str(f) for f in copied(rig).rglob("*") if f.is_file()]
        claim("new host: R2's events are in the record's copy", rc == 0 and remote.is_file() and '"step":"R2","event":"pass"' in remote.read_text(), f"{rc} {err[-300:]}")
        claim("new host: no plan or apply file (they carry pilot.tfvars values) is ever handed to s3 cp; the record keeps their digests",
              rc == 0 and uploaded and not any("R2-plan" in f or "R2-apply" in f for f in uploaded + stored)
              and any(l.get("event") == "planned" and l.get("plan_sha256") for l in rig.record()), f"{[f for f in uploaded if 'plan' in f]}")
    case("r2 copied", r2_copied)

    def fetched_record(rig):
        n = NewHost(rig)
        rig.touch("fail-apply")
        rc1, _, _ = n.run()
        shutil.rmtree(rig.config / "recovery-rid")
        (rig.config / "recovery-rid.jsonl").unlink()
        shutil.copytree(copied(rig), rig.config, dirs_exist_ok=True)
        rig.drop("fail-apply")
        rc2, _, err2 = n.run()
        calls = tf_calls(rig.log())
        claim("new host: a record fetched from its copy (with no plan files) makes a fresh plan and goes on",
              rc1 != 0 and rc2 == 0 and any(c.startswith("plan -var") for c in calls) and passed(rig.record(), "R2").get("new_instance") == NEW, f"{rc1} / {rc2} {err2[-300:]}")
    case("fetched record", fetched_record)

    def terminated_later(rig):
        n = NewHost(rig)
        rig.put("state", "terminated")
        rig.put("plan.json", plan(eip_before={**EIP_BEFORE, "instance": "", "association_id": "", "network_interface": "", "private_ip": "", "private_dns": ""}))
        rc, _, err = n.run()
        seen = [l for l in rig.record() if l.get("step") == "R2" and l.get("event") == "old_state"]
        claim("new host: an old host stopped at R1 and terminated before R2's plan is described again, recorded and its unassociated address accepted",
              rc == 0 and seen and seen[-1].get("state") == "terminated", f"{rc} {err[-400:]}")
    case("terminated later", terminated_later)

    def lag(rig):
        n = NewHost(rig)
        rig.touch("eip-not-moved")
        rc1, _, err1 = n.run()
        rig.drop("eip-not-moved")
        rc2, _, err2 = n.run()
        claim("new host: an address not yet shown on the new instance right after the apply stops with a plain re-run of R2, which reconciles it without a second apply",
              rc1 != 0 and "run R2 again" in err1 and rc2 == 0 and rig.text("applies") == "1", f"{rc1} {err1[-300:]} / {rc2} {err2[-300:]}")
    case("lag", lag)

    def not_on_main(rig):
        n = NewHost(rig)
        (rig.repo / "later.txt").write_text("x\n")
        rig.commit_local()
        rc, _, err = n.run()
        claim("new host: a release commit that is not on origin/main is refused before state rm", rc != 0 and "state rm aws_instance.exchange" not in tf_calls(rig.log())
              and "origin/main" in err, f"{rc} {err[-300:]}")
    case("not on main", not_on_main)

    def crash_create(rig):
        n = NewHost(rig)
        rig.touch("crash-after-create")
        rc1, _, _ = n.run()
        rc2, _, err2 = n.run()
        claim("new host: a run after an apply that made the instance, moved the address and died reconciles it from the state and does not apply again",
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
              rc2 == 0 and "state rm aws_instance.exchange" not in calls and not applied(calls) and "pass" in events(n.rig.record(), "R2"),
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

    def waive_after_r8(rig):
        s = Signers(rig)
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op2")])
        n = NewHost(rig)
        rc1, _, err1 = n.run()
        steps = [{"recovery": "rid", "step": st, "event": "pass", "time": "t", **({"h_archive": "4074aaaa:91778:abcd"} if st == "R6.catch_up" else {})} for st in STEPS[:-1]]
        steps.append({"recovery": "rid", "step": "R8.prove_owners", "event": "stop", "time": "t",
                      "why": f"R8: no owners list of the recovered journal {JOURNAL} (1 lists of other journals left out)"})
        s.steps.write_text("".join(json.dumps(l) + "\n" for l in steps))
        rc_p, statement, err_p = rig.run("verify-approvals.sh", "rid", "no-owners-list", "--steps", str(s.steps), "--print")
        sigs = [s.sign("op1", statement, "w1.sig"), s.sign("op2", statement, "w2.sig")]
        rc2, _, err2 = rig.run("new-host.sh", "rid", "waive-owners", "--steps", str(s.steps), *sigs)
        r2 = json.loads((rig.fake / "host-recovery" / "r2.json").read_text()) if (rig.fake / "host-recovery" / "r2.json").is_file() else {}
        claim("new host: after R8 found no owners list of the recovered journal, two signed approvals put the waiver into the host's r2.json",
              rc1 == 0 and rc_p == 0 and rc2 == 0 and (r2.get("owners_waiver") or {}).get("statement") == statement.strip() and len(r2.get("owners", [])) == 1,
              f"{rc1} {err1[-200:]} / {rc_p} {err_p[-200:]} / {rc2} {err2[-300:]} {r2}")
    case("waive after r8", waive_after_r8)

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
        copy = cfg / "recovery-r1" / "R2-plan.tfplan"
        copy.parent.mkdir()
        copy.write_text("plan")
        (work / "log").write_text("")
        ok = [subprocess.run(["bash", str(work / "pilot-tf.sh"), *a], env=env, capture_output=True, text=True, timeout=60).returncode
              for a in (["show", "-json", str(copy)], ["apply", str(copy)])]
        elsewhere = rig.tmp / "elsewhere" / "recovery-r1" / "R2-plan.tfplan"
        elsewhere.parent.mkdir(parents=True)
        for f in (cfg / "other.plan", cfg / "recovery-r1" / "other.plan", elsewhere):
            f.write_text("plan")
        bad = [subprocess.run(["bash", str(work / "pilot-tf.sh"), *a], env=env, capture_output=True, text=True, timeout=60).returncode
               for a in (["apply", str(cfg / "other.plan")], ["show", "-json", str(cfg / "other.plan")], ["apply", str(cfg / "recovery-r1" / "other.plan")],
                         ["apply", str(elsewhere)], ["show", "-json", str(elsewhere)])]
        outside = rig.tmp / "outside.plan"
        outside.write_text("plan")
        (cfg / "recovery-r2").mkdir()
        (cfg / "recovery-r2" / "R2-plan.tfplan").symlink_to(outside)
        (rig.tmp / "real-folder").mkdir()
        (rig.tmp / "real-folder" / "R2-plan.tfplan").write_text("plan")
        (cfg / "recovery-r3").symlink_to(rig.tmp / "real-folder")
        bad += [subprocess.run(["bash", str(work / "pilot-tf.sh"), *a], env=env, capture_output=True, text=True, timeout=60).returncode
                for a in (["apply", str(cfg / "recovery-r2" / "R2-plan.tfplan")], ["show", "-json", str(cfg / "recovery-r2" / "R2-plan.tfplan")],
                          ["apply", str(cfg / "recovery-r3" / "R2-plan.tfplan")])]
        logged = (work / "log").read_text().splitlines()
        claim("pilot-tf.sh: show -json and apply take a recovery's own plan copy, and still refuse any other plan file",
              ok == [0, 0] and all(b != 0 for b in bad) and any(l.endswith(f"show -json {copy}") for l in logged) and any(l.endswith(f"apply -input=false {copy}") for l in logged),
              f"{ok} {bad} {logged}")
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
              "commit": "0" * 40, "owners": owners, "owners_waiver": waiver, "owners_evidence": "e" * 64, **override}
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

    def slow_cut(rig):
        c = Recover(rig)
        rig.put("cut-sleep", "40")
        t = time.monotonic()
        rc, _, err = c.run("run", extra={"FBX_RECOVERY_PROMOTE_S": "3"})
        took = time.monotonic() - t
        claim("recover: R5's bound covers the cut query too (its own default was 1,800 s), so a query that does not answer stops R5 at the bound",
              rc != 0 and c.last("R5.postgres") == "stop" and took < 30, f"{rc} {took:.1f} s {err[-200:]}")
    case("slow cut", slow_cut)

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

    other = "cd" * 32
    recover_case("other journal only", stops_at("recover: owners lists of another journal on the same host are left out, and with none of the recovered journal R8 stops for the waiver",
                                                 "R8.prove_owners", want="no owners list of the recovered journal"),
                 lists=[owners_doc([("ee" * 16, "66666666-6666-4666-8666-666666666666", "open")], journal_head=900000, journal=other)])

    def other_left_out(c, rc, out, err):
        claim("recover: an owners list of an earlier journal is counted, printed and left out when a list of the recovered journal remains",
              rc == 0 and re.search(rf"^other-journal \S+ journal {other}", out, re.M), f"{rc} {err[-300:]} {out[-300:]}")
    recover_case("other journal left out", other_left_out,
                 lists=[owners_doc([("ee" * 16, "66666666-6666-4666-8666-666666666666", "open")], journal_head=900000, journal=other), owners_doc(LISTED, journal_head=90300)])

    def old_format(c, rc, out, err):
        claim("recover: a list written before lists named their journal is counted, printed and left out",
              rc == 0 and re.search(r"^other-journal \S+ journal none", out, re.M), f"{rc} {err[-300:]} {out[-300:]}")
    legacy = owners_doc(LISTED, journal_head=90300)
    legacy.pop("journal")
    legacy["format"] = "fbx-owners-2"
    recover_case("old format", old_format, lists=[legacy, owners_doc(LISTED, journal_head=90300)])

    def never_opened(c, rc, out, err):
        claim("recover: a key-store row still opening, which the journal never opened, is counted and printed, as prove-accounts treats it",
              rc == 0 and re.search(r"^opening-never-opened " + "ff" * 16, out, re.M), f"{rc} {err[-300:]} {out[-300:]}")
    recover_case("never opened", never_opened, lists=[owners_doc(LISTED + [("ff" * 16, "77777777-7777-4777-8777-777777777777", "opening")], journal_head=90300)])

    def waived_after_stop(rig):
        c = Recover(rig, lists=[owners_doc(LISTED, journal_head=900000, journal=other)])
        rc1, _, err1 = c.run("run")
        record = (c.dir / "rid" / "steps.jsonl").read_bytes()
        statement = (f"fbx-recovery-approval-1 recovery=rid gate=no-owners-list old={OLD} new={NEW} commit={'0' * 40} head={c.head} "
                     f"evidence={hashlib.sha256(record).hexdigest()}")
        r2 = json.loads((c.dir / "rid" / "r2.json").read_text())
        r2["owners_waiver"] = {"statement": statement, "principals": ["fbx-operator-1", "fbx-operator-2"]}
        (c.dir / "rid" / "r2.json").write_text(json.dumps(r2))
        rc2, out2, err2 = c.run("retry", "R8.prove_owners", "the owner approved going on with no list of this journal")
        claim("recover: a waiver signed over this R8 stop (the steps file as it stood) passes R8 at the retry",
              rc1 != 0 and rc2 == 0 and re.search(r"^PASS owners: no list of the recovered journal; waived", out2, re.M), f"{rc1} {err1[-200:]} / {rc2} {err2[-300:]}")
    case("waived after stop", waived_after_stop)

    def waiver_other_stop(rig):
        c = Recover(rig, lists=[owners_doc(LISTED, journal_head=900000, journal=other)])
        c.run("run")
        first = hashlib.sha256((c.dir / "rid" / "steps.jsonl").read_bytes()).hexdigest()
        c.run("retry", "R8.prove_owners", "looked again")
        statement = f"fbx-recovery-approval-1 recovery=rid gate=no-owners-list old={OLD} new={NEW} commit={'0' * 40} head={c.head} evidence={first}"
        r2 = json.loads((c.dir / "rid" / "r2.json").read_text())
        r2["owners_waiver"] = {"statement": statement, "principals": ["fbx-operator-1", "fbx-operator-2"]}
        (c.dir / "rid" / "r2.json").write_text(json.dumps(r2))
        rc, _, err = c.run("retry", "R8.prove_owners", "the owner approved the first stop")
        claim("recover: a waiver approved for one R8 stop is refused at a second, different stop", rc != 0 and c.last("R8.prove_owners") == "stop" and "waiver" in err,
              f"{rc} {err[-300:]}")
    case("waiver other stop", waiver_other_stop)

    recover_case("truncated waiver", stops_at("recover: a waiver whose line is not the one this recovery's evidence rebuilds is refused", "R8.prove_owners", want="waiver"),
                 lists=[owners_doc(LISTED, journal_head=900000, journal=other)],
                 waiver={"statement": "fbx-recovery-approval-1 recovery=rid gate=no-owners-list", "principals": ["fbx-operator-1", "fbx-operator-2"]})

    for label, bad in (("malformed", "{not json"), ("wrong-host", owners_doc(LISTED, journal_head=900000, journal=other, host="ip-10-9-9-9")),
                       ("unknown-format", {**owners_doc(LISTED, journal_head=900000, journal=other), "format": "fbx-owners-9"})):
        recover_case(f"bad {label}", stops_at(f"recover: a {label} list beside a valid list of the recovered journal stops R8 (it is not left out as another journal's)",
                                              "R8.prove_owners"), lists=[bad, owners_doc(LISTED, journal_head=90300)])
    bad_digest = owners_doc(LISTED, journal_head=900000, journal=other)
    bad_digest["owners"] = bad_digest["owners"][:-1]
    for label, value in (("malformed journal", "xyz"), ("missing journal", None)):
        bad_journal = owners_doc(LISTED, journal_head=90300)
        if value is None:
            bad_journal.pop("journal")
        else:
            bad_journal["journal"] = value
        recover_case(label, stops_at(f"recover: a current-format list with a {label} beside a valid list of the recovered journal stops R8", "R8.prove_owners", want="journal"),
                     lists=[bad_journal, owners_doc(LISTED, journal_head=90300)])
    recover_case("bad digest", stops_at("recover: a list of another journal that does not match its own digest, beside a valid list, stops R8", "R8.prove_owners"),
                 lists=[bad_digest, owners_doc(LISTED, journal_head=90300)])
    recover_case("older disagrees", stops_at("recover: an older list in the lock window that names another owner stops R8", "R8.prove_owners"),
                 lists=[owners_doc(changed, journal_head=50), owners_doc(LISTED, journal_head=90300)])
    recover_case("no list no waiver", stops_at("recover: no owners list and no signed waiver stops R8", "R8.prove_owners", want="no-owners-list"), lists=[])

    def waived(c, rc, out, err):
        claim("recover: no owners list with R2's waiver, signed over R1's manifest, passes R8 and names the approvers",
              rc == 0 and re.search(r"^PASS owners: no list of the recovered journal; waived by fbx-operator-1 and fbx-operator-2", out, re.M), f"{rc} {err[-300:]} {out[-300:]}")
    recover_case("waived", waived, lists=[], waiver={"statement": f"fbx-recovery-approval-1 recovery=rid gate=no-owners-list old={OLD} new=- commit={'0' * 40} head=- evidence={'e' * 64}",
                                                    "principals": ["fbx-operator-1", "fbx-operator-2"]})
    recover_case("waived other recovery", stops_at("recover: an R2 waiver signed for another recovery's manifest is refused", "R8.prove_owners", want="waiver"), lists=[],
                 waiver={"statement": f"fbx-recovery-approval-1 recovery=rid gate=no-owners-list old={OLD} new=- commit={'0' * 40} head=- evidence={'f' * 64}",
                         "principals": ["fbx-operator-1", "fbx-operator-2"]})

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
        launch = next((i for i, l in enumerate(lines) if "seq = 1" in l), None)
        rows = next((i for i, l in enumerate(lines) if "FROM account" in l), None)
        put = [l for l in lines if "put-object" in l]
        claim("owners list: the daily list holds every key-store owner, the journal head read before them, its own digest and host, put with a checksum by an image pinned by digest",
              rc == 0 and re.fullmatch(rf"owners/{HOST}-\d{{8}}T\d{{6}}Z\.json", key) and doc.get("host") == HOST and doc.get("journal_head") == 90300
              and head is not None and rows is not None and head < rows and launch is not None and launch < rows and doc.get("journal") == JOURNAL
              and len(owners) == 4 and doc.get("owners_sha256") == digest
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

    def appended(s):
        recovery_record(s.rig, s.rig.commit, lists=1)
        lines = [json.loads(l) for l in s.steps.read_text().splitlines()][:-1]
        lines.append({"recovery": "rid", "step": "R8.prove_owners", "event": "stop", "time": "t",
                      "why": f"R8: no owners list of the recovered journal {JOURNAL} (1 lists of other journals left out)"})
        text = "".join(json.dumps(l) + "\n" for l in lines)
        s.steps.write_text(text)
        rc1, st1, err1 = s.rig.run("verify-approvals.sh", "rid", "no-owners-list", "--steps", str(s.steps), "--print")
        s.steps.write_text(text + json.dumps({"recovery": "rid", "event": "preflight", "time": "later"}) + "\n")
        rc2, st2, err2 = s.rig.run("verify-approvals.sh", "rid", "no-owners-list", "--steps", str(s.steps), "--print")
        fields = dict(f.split("=", 1) for f in st2.split()[1:]) if rc2 == 0 else {}
        claim("approvals: the no-owners-list line digests the steps file up to its last R8 stop, as R8 does, so a line appended after the stop changes nothing",
              rc1 == 0 and rc2 == 0 and st1 == st2 and fields.get("evidence") == hashlib.sha256(text.encode()).hexdigest(), f"{rc1} {err1[-200:]} / {rc2} {err2[-200:]} {st1!r} {st2!r}")
    approval_case("appended", appended)

    def no_list_gate(s):
        recovery_record(s.rig, s.rig.commit, lists=0)
        st = s.statement("no-owners-list")
        rc, out, err = s.verify("no-owners-list", s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig"), steps=False)
        recovery_record(s.rig, s.rig.commit, lists=1)
        rc2, _, err2 = s.verify("no-owners-list", s.sign("op1", st, "c.sig"), s.sign("op2", st, "d.sig"), steps=False)
        claim("approvals: the no-owners-list statement passes only when R1 found no list", rc == 0 and rc2 != 0 and "gate=no-owners-list" in st,
              f"{rc} {err[-200:]} / {rc2} {err2[-200:]}")
    approval_case("no list gate", no_list_gate)

    def not_on_main(s):
        (s.rig.repo / "later.txt").write_text("x\n")
        s.rig.commit_local()
        _retarget(s.rig)
        st = s.statement("r11-reopen")
        return [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")]
    refused_approval("approvals: a release commit that is not on origin/main is refused", not_on_main, "origin/main")

    def incident(s):
        (s.rig.config / "recovery-rid.jsonl").unlink()
        rc, st, err = s.rig.run("verify-approvals.sh", "rid2", "new-incident", "--after", "rid", "--instance", NEW, "--print")
        sigs = [s.sign("op1", st, "a.sig"), s.sign("op2", st, "b.sig")] if rc == 0 else ["x", "y"]
        rc2, out2, err2 = s.rig.run("verify-approvals.sh", "rid2", "new-incident", "--after", "rid", "--instance", NEW, *sigs)
        rc3, _, err3 = s.rig.run("verify-approvals.sh", "rid2", "new-incident", "--after", "rid", "--instance", OLD, *sigs)
        fields = dict(f.split("=", 1) for f in st.split()[1:]) if rc == 0 else {}
        claim("approvals: a new incident is approved over a line naming the new recovery, the earlier one and the instance to fence, without any record",
              rc == 0 and rc2 == 0 and rc3 != 0 and fields.get("gate") == "new-incident" and fields.get("old") == NEW and fields.get("head") == "after:rid"
              and fields.get("recovery") == "rid2", f"{rc} {err[-200:]} / {rc2} {err2[-200:]} / {rc3} {err3[-200:]}")
    approval_case("new incident", incident)

    def witness(s):
        operator = s.statement("r11-reopen")
        r2 = s.rig.tmp / "r2.json"
        r2.write_text(json.dumps({"format": "fbx-recovery-r2-1", "recovery": "rid", "old_instance": OLD, "new_instance": NEW, "commit": s.rig.commit}))
        (s.rig.config / "recovery-rid.jsonl").unlink()
        rc, st, err = s.rig.run("verify-approvals.sh", "rid", "r11-reopen", "--steps", str(s.steps), "--r2", str(r2), "--print")
        claim("approvals: the witness prints the same R11 line from the host's r2.json and steps.jsonl, without the operator's record",
              rc == 0 and st == operator, f"{rc} {st!r} {operator!r} {err[-200:]}")
    approval_case("witness", witness)

    def wrong_stop(s):
        recovery_record(s.rig, s.rig.commit, lists=1)
        lines = [json.loads(l) for l in s.steps.read_text().splitlines()]
        lines[-1] = {"recovery": "rid", "step": "R8.prove_owners", "event": "stop", "time": "t", "why": "R8: prove-accounts refused (exit 1)"}
        s.steps.write_text("".join(json.dumps(l) + "\n" for l in lines))
        return ["x", "y"]
    refused_approval("approvals: a no-owners-list waiver after R8 is refused unless R8 stopped for no list of the recovered journal", wrong_stop, "no owners list",
                     gate="no-owners-list")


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
    claim("documents: the plan's section 19 has its review round 2 table and says what the scripts do not defend against",
          "Review round 2" in plan_text and "What the scripts do not defend against" in plan_text, "no round 2 table or scope")
    r11 = section[section.index("**R11."):section.index("**R12.")]
    claim("documents: R9 and R11 keep the steps file, statements and signatures in the recovery's record folder, not in the checkout",
          "~/.config/fbx/recovery-<recovery id>/" in r11 and "steps.jsonl --print > r11.txt" not in r11, r11[:400])
    verifier = runbook[runbook.index("## Turning the verifier host on"):runbook.index("## Shell helpers")]
    claim("documents: turning the verifier on stops if the plan destroys or replaces anything, now that -var verifier_ami takes effect",
          "Stop if the plan destroys or replaces" in verifier, verifier[:400])
    claim("documents: the runbook's R8 retry carries its note and its waiver commands use the record folder",
          "retry R8.prove_owners '<what was done>'" in section and "no-owners-list --steps \"$D/steps.jsonl\"" in section, "bare retry or steps path")
    claim("documents: the runbook says what to do with a record lost and never copied", "A record lost with no copy" in section, "no paragraph")
    lost = " ".join(section[section.index("**A record lost with no copy**"):].split("\n\n")[0].split()) if "**A record lost with no copy**" in section else ""
    claim("documents: a record lost with no copy is rebuilt as the R1 begin line only, so R1 can still run and write its own pass",
          "`begin` line only" in lost and "`pass`" not in lost.replace("its own `pass`", ""), lost[:300])
    recover_sh = (RECOVERY / "recover.sh").read_text() if (RECOVERY / "recover.sh").is_file() else ""
    claim("documents: recover.sh checks for curl, which the instance metadata read needs", re.search(r"^for tool in [^;]*\bcurl\b", recover_sh, re.M), recover_sh[:200])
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
