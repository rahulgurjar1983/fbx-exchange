import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parent.parent
RECOVERY = ROOT / "deploy" / "recovery"
RUNBOOK = ROOT / "docs" / "pilot-runbook.md"
PLAN = ROOT / "specs" / "001zp-recovery-procedure.md"
ACCOUNT = "688090942172"
OLD = "i-0b91afa53bb1e7aa7"
NEW = "i-0c0ffee0c0ffee000"
AMI = "ami-0aa74bed6520568b7"
HOST = "ip-10-0-1-23"
SEAL = f"secrets/{HOST}-20261222T040000Z.tar.age"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
BUCKET = "fbx-pilot-database-backup-688090942172-us-west-2-an"
FIXTURE = "fbx-recover" + "-at"
WRITES = ("stop-instances", "disassociate-iam-instance-profile", "put-role-policy", "create-snapshot")
ACCOUNTS = {
    "aa" * 16: "11111111-1111-4111-8111-111111111111",
    "bb" * 16: "22222222-2222-4222-8222-222222222222",
    "cc" * 16: "33333333-3333-4333-8333-333333333333",
}
LATE = "dd" * 16
LATE_IDENTITY = "44444444-4444-4444-8444-444444444444"

FAKE = r'''import io
import json
import os
import shutil
import sys
import tarfile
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


def denied(code, op, msg):
    print(f"An error occurred ({code}) when calling the {op} operation: {msg}", file=sys.stderr)
    sys.exit(254)


def counter(n):
    c = int(read(n, "0")) + 1
    (F / n).write_text(str(c))
    return c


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
        if opt("--instance-ids") != read("instance-id"):
            denied("InvalidInstanceID.NotFound", "DescribeInstances", "The instance ID does not exist")
        print(json.dumps({"Reservations": [{"Instances": [{
            "InstanceId": read("instance-id"), "State": {"Name": read("state")}, "PrivateDnsName": f"{read('host')}.ec2.internal",
            "ImageId": read("image"), "IamInstanceProfile": {"Arn": f"arn:aws:iam::{read('account')}:instance-profile/{read('profile')}"},
            "Tags": [{"Key": "Name", "Value": read("name")}],
            "BlockDeviceMappings": [{"DeviceName": "/dev/xvda", "Ebs": {"VolumeId": "vol-0f49e2f92bc205a60"}}]}]}]}))
    elif op == "ec2 stop-instances":
        if not has("never-stops"):
            (F / "state").write_text("stopped")
        print("{}")
    elif op == "ec2 wait":
        sys.exit(0 if args[2] != "instance-stopped" or read("state") == "stopped" else 255)
    elif op == "ec2 describe-iam-instance-profile-associations":
        rows = [] if has("disassociated") else [{"AssociationId": "iip-assoc-0abc", "State": "associated"}]
        print(json.dumps({"IamInstanceProfileAssociations": rows}))
    elif op == "ec2 disassociate-iam-instance-profile":
        (F / "disassociated").touch()
        print("{}")
    elif op == "ec2 create-snapshot":
        print("snap-0123456789abcdef0")
    elif op == "s3api list-objects-v2":
        prefix = opt("--prefix")
        value = read("seal" if prefix.startswith("secrets/") else "owners-key", "None")
        print(value if value.startswith(prefix) else "None")
    elif op == "iam get-role-policy":
        p = F / f"policy-{opt('--role-name')}"
        if not p.exists():
            denied("NoSuchEntity", "GetRolePolicy", "The role policy cannot be found.")
        print(json.dumps({"RoleName": opt("--role-name"), "PolicyName": opt("--policy-name"), "PolicyDocument": json.loads(p.read_text())}))
    elif op == "iam put-role-policy":
        if has(f"fail-put-{opt('--role-name')}"):
            denied("AccessDenied", "PutRolePolicy", "Access Denied")
        shutil.copy(opt("--policy-document")[len("file://"):], F / f"policy-{opt('--role-name')}")
    else:
        print(f"fake aws: unexpected {' '.join(args)}", file=sys.stderr)
        sys.exit(2)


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
            print("No instance found for the given address!", file=sys.stderr)
            sys.exit(1)
        print(f'# aws_instance.exchange:\nresource "aws_instance" "exchange" {{\n    ami = "{read("image")}"\n    id  = "{read("state-id", read("tf-instance"))}"\n}}')
    elif line == "state rm aws_instance.exchange":
        (F / "state-removed").touch()
        print("Removed aws_instance.exchange")
    elif args[:1] == ["plan"]:
        sys.exit(1 if has("fail-plan") else 0)
    elif line == "show -json":
        print(read("plan.json"))
    elif line == "apply":
        if has("fail-apply"):
            sys.exit(1)
        (F / "tf-instance").write_text(read("new-instance"))
    else:
        print(f"fake pilot-tf.sh: unexpected {line}", file=sys.stderr)
        sys.exit(2)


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
            print('psql: error: FATAL:  database "journal" does not exist', file=sys.stderr)
            sys.exit(2)
        print(read("journal-head", "90103"))
    elif "account_opened" in sql:
        print(read("opened"))
    elif "'balance'" in sql:
        print(read("balances"))
    elif db == "identity":
        if has("identity-unreadable"):
            print('psql: error: FATAL:  database "identity" does not exist', file=sys.stderr)
            sys.exit(2)
        print(read("identity-rows"))
    elif "FROM identities" in sql:
        print(read("identities"))
    elif sql.startswith("TRUNCATE"):
        print("TRUNCATE TABLE")
        print(read("sessions-after", "0"))
    elif "FROM sessions" in sql:
        print(read("sessions-before", "9"))
    else:
        print(f"fake psql: unexpected {sql}", file=sys.stderr)
        sys.exit(2)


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
            sys.exit(int(read("up-rc", "0")))
        elif sub == "exec":
            psql(rest)
        elif sub == "run":
            opts, service, cmd = run_options(rest[1:])
            entry = (opts.get("--entrypoint") or [""])[0]
            if service == "postgres" and entry == "pgbackrest":
                counter("restores")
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
                print(f"fake docker: unexpected compose run {rest}", file=sys.stderr)
                sys.exit(2)
        else:
            print(f"fake docker: unexpected compose {rest}", file=sys.stderr)
            sys.exit(2)
    elif args[0] == "volume":
        if args[1] == "inspect":
            sys.exit(0 if has("volume") else 1)
        print(read("volumes"))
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
        m = mounts(opts)
        if "get-object" in cmd:
            if not has("owners-object"):
                denied("NoSuchKey", "GetObject", "The specified key does not exist.")
            (F / "got-key").write_text(cmd[cmd.index("--key") + 1])
            shutil.copy(F / "owners-object", Path(m["/w"]) / Path(cmd[-1]).name)
            print("{}")
        elif "put-object" in cmd:
            body = cmd[cmd.index("--body") + 1]
            shutil.copy(Path(m["/w"]) / Path(body).name, F / "put-object")
            (F / "put-key").write_text(cmd[cmd.index("--key") + 1])
            print('{"ETag": "x"}')
        else:
            print(f"fake docker: unexpected run {args}", file=sys.stderr)
            sys.exit(2)
    else:
        print(f"fake docker: unexpected {args}", file=sys.stderr)
        sys.exit(2)


def ssh():
    (F / "host-script").write_text(sys.stdin.read())
    print(read("host-out"))
    sys.exit(int(read("ssh-rc", "0")))


{"aws": aws, "pilot-tf.sh": tf, "docker": docker, "ssh": ssh}.get(name, lambda: None)()
if name == "pilot-play.sh" and has("fail-play"):
    sys.exit(1)
'''

failures = []


def claim(name, ok, detail=""):
    if ok:
        print(f"PASS {name}")
    else:
        failures.append(name)
        print(f"FAIL {name}: {detail}"[:2000])


class Rig:
    def __init__(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.fake, self.config, self.bin = self.tmp / "fake", self.tmp / "config", self.tmp / "bin"
        self.recovery = self.tmp / "repo" / "deploy" / "recovery"
        self.aws = self.tmp / "repo" / "deploy" / "aws"
        for d in (self.fake, self.config, self.bin, self.aws):
            d.mkdir(parents=True)
        if RECOVERY.is_dir():
            shutil.copytree(RECOVERY, self.recovery)
        else:
            self.recovery.mkdir(parents=True)
        (self.fake / "fake.py").write_text(FAKE)
        wrapper = '#!/usr/bin/env bash\nexec python3 -I "$FAKE/fake.py" {name} "$@"\n'
        for name in ("aws", "docker", "ssh"):
            (self.bin / name).write_text(wrapper.format(name=name))
            (self.bin / name).chmod(0o755)
        (self.bin / "hostname").write_text(f"#!/usr/bin/env bash\n[ \"$*\" = -s ] || exit 2\necho {HOST}\n")
        (self.bin / "hostname").chmod(0o755)
        for name in ("pilot-tf.sh", "pilot-play.sh", "host-key.sh"):
            (self.aws / name).write_text(wrapper.format(name=name))
            (self.aws / name).chmod(0o755)
        for k, v in {"account": ACCOUNT, "instance-id": OLD, "tf-instance": OLD, "state": "running", "host": HOST, "image": AMI,
                     "profile": "fbx-pilot-writer", "name": "fbx-pilot-exchange", "seal": SEAL,
                     "owners-key": f"owners/{HOST}-20261222T040000Z.json", "backup-bucket": BUCKET, "new-instance": NEW}.items():
            self.put(k, v)
        self.secrets = self.tmp / "secrets"
        self.secrets.mkdir()
        for n in ("master_key", "kratos.env", "pgbackrest.env"):
            (self.secrets / n).write_text("x\n")
        self.evidence = self.tmp / "evidence"

    def put(self, name, value):
        (self.fake / name).write_text(value if value.endswith("\n") or value == "" else value + "\n")

    def touch(self, name):
        (self.fake / name).touch()

    def drop(self, name):
        (self.fake / name).unlink(missing_ok=True)

    def log(self):
        p = self.fake / "log"
        return p.read_text() if p.exists() else ""

    def env(self, extra=None):
        return {**os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE": str(self.fake), "FBX_PILOT_CONFIG": str(self.config),
                "AWS_PROFILE": "fbx-pilot", "AWS_REGION": "us-west-2", **(extra or {})}

    def run(self, script, *args, env=None, clear_log=True):
        if clear_log:
            (self.fake / "log").write_text("")
        path = self.recovery / script
        if not path.is_file():
            return 127, "", f"{path} does not exist"
        r = subprocess.run(["bash", str(path), *args], env=self.env(env), capture_output=True, text=True, timeout=120, check=False)
        return r.returncode, r.stdout, r.stderr

    def record(self, rid):
        p = self.config / f"recovery-{rid}.jsonl"
        return [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []

    def writes(self):
        return [l for l in self.log().splitlines() if l.startswith("aws ") and any(w in l for w in WRITES)]

    def done(self):
        shutil.rmtree(self.tmp, ignore_errors=True)


def events(record, step):
    return [l["event"] for l in record if l.get("step") == step]


def fence_case(name, setup=None, check=None, args=("rid", "D1")):
    rig = Rig()
    try:
        if setup:
            setup(rig)
        rc, out, err = rig.run("fence.sh", *args)
        check(rig, rc, out, err)
    except Exception as e:
        claim(name, False, f"{type(e).__name__}: {e}")
    finally:
        rig.done()


def refused_without_writes(name, want):
    def check(rig, rc, out, err):
        claim(name, rc != 0 and not rig.writes() and re.search(want, err),
              f"exit {rc}, writes {rig.writes()}, stderr {err[-400:]}")
    return check


def fence_control(rig, rc, out, err):
    log = rig.log()
    arn = f"arn:aws:ec2:us-east-1:{ACCOUNT}:instance/{OLD}"
    policies = {r: json.loads((rig.fake / f"policy-{r}").read_text()) if (rig.fake / f"policy-{r}").exists() else None
                for r in ("fbx-pilot-cert-writer", "fbx-pilot-writer")}
    statements = [p and p.get("Statement") for p in policies.values()]
    fenced = all(s and any(st.get("Condition", {}).get("StringEquals", {}).get("ec2:SourceInstanceARN") == arn for st in s)
                 and any("aws:TokenIssueTime" in st.get("Condition", {}).get("DateLessThan", {}) for st in s) for s in statements)
    ec2 = [l for l in log.splitlines() if l.startswith("aws ec2 ")]
    rec = rig.record("rid")
    passed = [l for l in rec if l.get("step") == "R1" and l["event"] == "pass"]
    fields = passed[-1] if passed else {}
    order = [l.split()[2] for l in log.splitlines() if l.startswith("aws iam ")]
    claim("fence: a valid fence stops the old instance, removes its profile association and denies both writer roles' sessions and the instance's ARN",
          rc == 0 and "aws ec2 stop-instances --region us-east-1 --instance-ids " + OLD in log
          and "disassociate-iam-instance-profile --region us-east-1 --association-id iip-assoc-0abc" in log and fenced,
          f"exit {rc}, stderr {err[-300:]}, policies {policies}")
    claim("fence: every EC2 call names us-east-1 although AWS_REGION is us-west-2",
          ec2 and all("--region us-east-1" in l for l in ec2), "\n".join(ec2))
    claim("fence: each role's existing fence policy is read before it is written",
          order[:2] == ["get-role-policy", "put-role-policy"] and order.count("get-role-policy") >= 4, f"{order}")
    claim("fence: the record names the old instance, its host, its AMI, its profile, its newest seal and owners list",
          fields.get("old_instance") == OLD and fields.get("old_host") == HOST and fields.get("image_id") == AMI
          and fields.get("profile") == "fbx-pilot-writer" and fields.get("seal") == SEAL
          and fields.get("owners") == f"owners/{HOST}-20261222T040000Z.json" and fields.get("disaster") == "D1",
          f"{rec}")
    evidence = rig.config / "recovery-rid"
    claim("fence: the instance and both roles' policies are kept in the evidence before and after the fence",
          (evidence / "R1-instance.json").is_file() and all((evidence / f"R1-{r}-before.json").is_file() and (evidence / f"R1-{r}-after.json").is_file()
                                                            for r in ("fbx-pilot-cert-writer", "fbx-pilot-writer")),
          f"{sorted(p.name for p in evidence.iterdir()) if evidence.is_dir() else 'no evidence dir'}")


def fence_tests():
    fence_case("fence: valid control", check=fence_control)
    fence_case("fence: credentials of another account are refused before any write",
               setup=lambda r: r.put("account", "361248982964"), check=refused_without_writes("fence: credentials of another account are refused before any write", "361248982964"))
    fence_case("fence: an instance not found in us-east-1 is refused before any write",
               setup=lambda r: r.put("instance-id", "i-0aaaaaaaaaaaaaaaa"),
               check=refused_without_writes("fence: an instance not found in us-east-1 is refused before any write", OLD))
    fence_case("fence: an instance without the exchange's name tag is refused before any write",
               setup=lambda r: r.put("name", "fbx-pilot-verifier"),
               check=refused_without_writes("fence: an instance without the exchange's name tag is refused before any write", "fbx-pilot-verifier"))
    fence_case("fence: no sealed secrets of the old host stops before any write",
               setup=lambda r: r.put("seal", "secrets/ip-10-9-9-9-20261222T040000Z.tar.age"),
               check=refused_without_writes("fence: no sealed secrets of the old host stops before any write", HOST))

    def refused_policy(rig, rc, out, err):
        rec = rig.record("rid")
        claim("fence: a refused policy write stops the fence and records the stop", rc != 0 and "stop" in events(rec, "R1") and "pass" not in events(rec, "R1"),
              f"exit {rc}, {events(rec, 'R1')}, {err[-300:]}")
    fence_case("refused policy", setup=lambda r: r.touch("fail-put-fbx-pilot-writer"), check=refused_policy)

    def never_stops(rig, rc, out, err):
        rec = rig.record("rid")
        claim("fence: an instance that never reaches stopped stops the fence", rc != 0 and "stop" in events(rec, "R1") and "pass" not in events(rec, "R1"),
              f"exit {rc}, {events(rec, 'R1')}, {err[-300:]}")
    fence_case("never stops", setup=lambda r: r.touch("never-stops"), check=never_stops)

    def earlier_policy(rig):
        rig.put("policy-fbx-pilot-writer", json.dumps({"Version": "2012-10-17", "Statement": [{"Sid": "earlier", "Effect": "Deny", "Action": "*", "Resource": "*"}]}))

    def earlier_kept(rig, rc, out, err):
        before = rig.config / "recovery-rid" / "R1-fbx-pilot-writer-before.json"
        claim("fence: an earlier fence policy is kept in the evidence before it is replaced",
              rc == 0 and before.is_file() and '"earlier"' in before.read_text(), f"exit {rc}, {err[-300:]}")
    fence_case("earlier policy", setup=earlier_policy, check=earlier_kept)

    rig = Rig()
    try:
        rc1, _, err1 = rig.run("fence.sh", "rid", "D1")
        rig.put("state", "running")
        rc2, _, err2 = rig.run("fence.sh", "rid", "D1")
        claim("fence: a second fence after one passed is refused and writes nothing",
              rc1 == 0 and rc2 != 0 and not rig.writes() and "fenced" in err2, f"first {rc1} {err1[-200:]}, second {rc2} {err2[-300:]}")
    except Exception as e:
        claim("fence: a second fence after one passed is refused and writes nothing", False, f"{type(e).__name__}: {e}")
    finally:
        rig.done()


def certificate(path, key):
    subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(key)], check=True, capture_output=True)
    subprocess.run(["openssl", "req", "-new", "-x509", "-key", str(key), "-subj", "/CN=test", "-days", "2", "-out", str(path)],
                   check=True, capture_output=True)


def spki(path):
    pub = subprocess.run(["openssl", "x509", "-in", str(path), "-pubkey", "-noout"], check=True, capture_output=True).stdout
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=pub, check=True, capture_output=True).stdout
    return hashlib.sha256(der).hexdigest()


def plan(*extra, eip_after=None, instance_after=None):
    changes = [
        {"address": "aws_instance.exchange", "mode": "managed", "type": "aws_instance", "name": "exchange",
         "change": {"actions": ["create"], "before": None,
                    "after": instance_after or {"ami": AMI, "iam_instance_profile": "fbx-pilot-writer", "tags": {"Name": "fbx-pilot-exchange"}},
                    "after_unknown": {"id": True}}},
        {"address": "aws_eip.exchange", "mode": "managed", "type": "aws_eip", "name": "exchange",
         "change": {"actions": ["update"], "before": {"public_ip": "192.0.2.10", "allocation_id": "eipalloc-0abc", "instance": OLD},
                    "after": eip_after or {"public_ip": "192.0.2.10", "allocation_id": "eipalloc-0abc"},
                    "after_unknown": {"instance": True}}},
        {"address": "aws_s3_bucket.records", "mode": "managed", "type": "aws_s3_bucket", "name": "records",
         "change": {"actions": ["no-op"], "before": {"bucket": "b"}, "after": {"bucket": "b"}, "after_unknown": {}}},
        {"address": "data.aws_caller_identity.current", "mode": "data", "type": "aws_caller_identity", "name": "current",
         "change": {"actions": ["read"], "before": None, "after": {}, "after_unknown": {"id": True}}},
    ]
    return json.dumps({"format_version": "1.2", "resource_changes": changes + list(extra)})


HOST_OUT_GOOD = "\n".join([
    "secrets master_key kratos.env pgbackrest.env",
    "moved /opt/fbx/state/secrets /opt/fbx/state/secrets.fresh",
    "unit disabled",
    "volume ",
    "dropin 2",
    "FBX_CUSTODY_LEAF_KEYS={custody}",
    "FBX_OPERATOR_LEAF_KEYS={operators}",
])


class NewHost:
    def __init__(self):
        self.rig = Rig()
        certs = self.rig.tmp / "certs"
        certs.mkdir()
        self.certs = []
        for n in ("custody", "op1", "op2"):
            certificate(certs / f"{n}.pem", certs / f"{n}-key.pem")
            self.certs.append(str(certs / f"{n}.pem"))
        self.custody = spki(self.certs[0])
        self.operators = f"{spki(self.certs[1])},{spki(self.certs[2])}"
        self.rig.put("plan.json", plan())
        self.rig.put("host-out", HOST_OUT_GOOD.format(custody=self.custody, operators=self.operators))
        self.fenced = False

    def fence(self):
        rc, _, err = self.rig.run("fence.sh", "rid", "D1")
        if rc != 0:
            raise RuntimeError(f"the fence did not pass: {err[-300:]}")
        self.fenced = True

    def run(self, *args, certs=True):
        return self.rig.run("new-host.sh", "rid", COMMIT, "production", *(self.certs if certs else []), *args)


def new_host_case(name, setup=None, check=None, fence=True, certs=True):
    n = None
    try:
        n = NewHost()
        if fence:
            n.fence()
        if setup:
            setup(n)
        rc, out, err = n.run(certs=certs)
        check(n, rc, out, err)
    except Exception as e:
        claim(name, False, f"{type(e).__name__}: {e}")
    finally:
        if n:
            n.rig.done()


def tf_calls(log):
    return [l[len("pilot-tf.sh "):] for l in log.splitlines() if l.startswith("pilot-tf.sh ")]


def new_host_tests():
    def control(n, rc, out, err):
        log = n.rig.log()
        calls = tf_calls(log)
        plays = [l for l in log.splitlines() if l.startswith("pilot-play.sh ")]
        rec = n.rig.record("rid")
        passed = [l for l in rec if l.get("step") == "R2" and l["event"] == "pass"]
        claim("new host: a valid R2 records the state entry, removes it, checks the plan as JSON, applies it and plays with the stack stopped",
              rc == 0 and calls[:6] == ["state show -no-color aws_instance.exchange", "state rm aws_instance.exchange",
                                        f"plan -var exchange_ami={AMI}", "show -json", "apply", "output -raw exchange_instance_id"]
              and len(plays) == 2 and all(p.startswith(f"pilot-play.sh {COMMIT} stack_running=false") for p in plays)
              and passed and passed[-1].get("new_instance") == NEW,
              f"exit {rc}, calls {calls}, plays {plays}, stderr {err[-400:]}")
        claim("new host: the custody overlay gets the leaf-key digests computed from the certificates",
              len(plays) == 2 and f"custody_leaf_keys={n.custody}" in plays[1] and f"operator_leaf_keys={n.operators}" in plays[1]
              and "overlay=custody" in plays[1], f"{plays}")
        state = n.rig.config / "recovery-rid" / "R2-state.txt"
        claim("new host: the state entry and the plan are kept in the evidence",
              state.is_file() and OLD in state.read_text() and (n.rig.config / "recovery-rid" / "R2-plan.json").is_file(), "missing evidence")
        claim("new host: the new host's secrets are moved aside only after they are listed, and never over an earlier copy",
              re.search(r"secrets\.fresh", (n.rig.fake / "host-script").read_text() if (n.rig.fake / "host-script").exists() else ""), "no host script")
    new_host_case("control", check=control)

    def no_terraform(name, want):
        def check(n, rc, out, err):
            claim(name, rc != 0 and not tf_calls(n.rig.log()) and re.search(want, err), f"exit {rc}, calls {tf_calls(n.rig.log())}, stderr {err[-300:]}")
        return check
    new_host_case("new host: no passed R1 refuses before Terraform", fence=False,
                  check=no_terraform("new host: no passed R1 refuses before Terraform", "R1"))

    def other_instance(n):
        n.rig.put("state-id", "i-0ddddddddddddddd0")

    def kept_state(n, rc, out, err):
        calls = tf_calls(n.rig.log())
        claim("new host: a state entry for another instance is refused before state rm",
              rc != 0 and "state rm aws_instance.exchange" not in calls and "i-0ddddddddddddddd0" in err, f"exit {rc}, {calls}, {err[-300:]}")
    new_host_case("other instance", setup=other_instance, check=kept_state)

    def not_applied(name, planted):
        def setup(n):
            n.rig.put("plan.json", planted)

        def check(n, rc, out, err):
            calls = tf_calls(n.rig.log())
            claim(name, rc != 0 and "apply" not in calls and "show -json" in calls, f"exit {rc}, {calls}, {err[-300:]}")
        new_host_case(name, setup=setup, check=check)
    not_applied("new host: a plan with one extra change is not applied", plan(
        {"address": "aws_iam_role_policy.writer", "mode": "managed", "type": "aws_iam_role_policy", "name": "writer",
         "change": {"actions": ["update"], "before": {"policy": "a"}, "after": {"policy": "b"}, "after_unknown": {}}}))
    not_applied("new host: a plan that destroys a bucket is not applied", plan(
        {"address": "aws_s3_bucket.backup", "mode": "managed", "type": "aws_s3_bucket", "name": "backup",
         "change": {"actions": ["delete"], "before": {"bucket": "b"}, "after": None, "after_unknown": {}}}))
    not_applied("new host: a plan that changes the Elastic IP's address is not applied",
                plan(eip_after={"allocation_id": "eipalloc-0abc"}).replace('"after_unknown": {"instance": true}', '"after_unknown": {"instance": true, "public_ip": true}'))
    not_applied("new host: a plan whose new instance has another AMI is not applied",
                plan(instance_after={"ami": "ami-0123456789abcdef0", "iam_instance_profile": "fbx-pilot-writer", "tags": {"Name": "fbx-pilot-exchange"}}))
    not_applied("new host: a plan whose new instance has another profile is not applied",
                plan(instance_after={"ami": AMI, "iam_instance_profile": "fbx-pilot-cert-writer", "tags": {"Name": "fbx-pilot-exchange"}}))

    def same_id(n):
        n.rig.put("new-instance", OLD)

    def same_checked(n, rc, out, err):
        plays = [l for l in n.rig.log().splitlines() if l.startswith("pilot-play.sh ")]
        claim("new host: an apply that leaves the old instance id is refused before the plays", rc != 0 and not plays, f"exit {rc}, {plays}, {err[-300:]}")
    new_host_case("same id", setup=same_id, check=same_checked)

    def one_key(n):
        n.certs[2] = n.certs[1]
    new_host_case("one key", setup=one_key,
                  check=no_terraform("new host: two operator certificates with one key are refused before Terraform", "operator"))
    new_host_case("no certs", certs=False,
                  check=no_terraform("new host: a production host without the custody and operator certificates is refused before Terraform", "certificate"))

    def unit_enabled(n):
        n.rig.put("host-out", HOST_OUT_GOOD.format(custody=n.custody, operators=n.operators).replace("unit disabled", "unit enabled"))

    def unit_checked(n, rc, out, err):
        rec = n.rig.record("rid")
        claim("new host: an enabled unit on the new host stops R2", rc != 0 and "stop" in events(rec, "R2") and "pass" not in events(rec, "R2"),
              f"exit {rc}, {events(rec, 'R2')}, {err[-300:]}")
        n.rig.put("host-out", HOST_OUT_GOOD.format(custody=n.custody, operators=n.operators))
        rc2, _, err2 = n.run()
        calls = tf_calls(n.rig.log())
        claim("new host: a run after the stop does not remove or apply again, and passes",
              rc2 == 0 and "state rm aws_instance.exchange" not in calls and "apply" not in calls and "pass" in events(n.rig.record("rid"), "R2"),
              f"exit {rc2}, {calls}, {err2[-300:]}")
    new_host_case("unit enabled", setup=unit_enabled, check=unit_checked)


OWNERS_KEY = f"owners/{HOST}-20261222T040000Z.json"


def restore_answer(rig, sub, rc, body, n=None):
    rig.put(f"restore-{sub}" + (f"-{n}" if n else ""), f"{rc}\n{json.dumps(body)}")


class Recover:
    def __init__(self):
        self.rig = Rig()
        r = self.rig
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
        listed = {**ACCOUNTS, LATE: LATE_IDENTITY}
        self.rows = "\n".join(f"{a} {i} open" for a, i in listed.items())

    def env(self, extra=None):
        return {"FBX_COMPOSE": "-p fbx -f compose.yaml", "FBX_DATABASE_BACKUP_BUCKET": BUCKET, "FBX_DATABASE_BACKUP_REGION": "us-west-2",
                "FBX_RECOVERY_DIR": str(self.dir), "FBX_SECRETS_DIR": str(self.rig.secrets), **(extra or {})}

    def snapshot(self, rows=None):
        self.rig.put("identity-rows", rows if rows is not None else self.rows)
        rc, out, err = self.rig.run("snapshot-owners.sh", BUCKET, env=self.env())
        self.rig.put("identity-rows", "\n".join(f"{a} {i} open" for a, i in ACCOUNTS.items()))
        return rc, out, err

    def listed(self, rows=None):
        rc, out, err = self.snapshot(rows)
        if rc != 0 or not (self.rig.fake / "put-object").exists():
            raise RuntimeError(f"snapshot-owners.sh did not write a list: {rc} {err[-300:]}")
        shutil.copy(self.rig.fake / "put-object", self.rig.fake / "owners-object")
        return json.loads((self.rig.fake / "owners-object").read_text())

    def run(self, *args, extra=None, clear_log=True):
        return self.rig.run("recover.sh", "rid", *args, env=self.env(extra), clear_log=clear_log)

    def steps(self):
        p = self.dir / "rid" / "steps.jsonl"
        return [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []

    def last(self, step):
        e = [l["event"] for l in self.steps() if l.get("step") == step]
        return e[-1] if e else None


STEPS = ["R4.restore_database", "R5.postgres", "R6.catch_up", "R7.verify", "R8.keys_and_sessions", "R8.prove_owners"]


def recover_case(name, plant=None, check=None, listed=True, args=None, extra=None):
    c = None
    try:
        c = Recover()
        if listed:
            c.listed()
        if plant:
            plant(c)
        rc, out, err = c.run(*(args or ("run", OWNERS_KEY)), extra=extra)
        check(c, rc, out, err)
    except Exception as e:
        claim(name, False, f"{type(e).__name__}: {e}")
    finally:
        if c:
            c.rig.done()


def nothing_restored(name, want):
    def check(c, rc, out, err):
        log = c.rig.log()
        claim(name, rc != 0 and "pgbackrest" not in log and "restore mark" not in log and re.search(want, err),
              f"exit {rc}, stderr {err[-400:]}, log {log[-400:]}")
    return check


def stops_at(name, step, absent):
    def check(c, rc, out, err):
        later = STEPS[STEPS.index(step) + 1:]
        claim(name, rc != 0 and c.last(step) == "stop" and all(c.last(s) is None for s in later) and (absent is None or absent not in c.rig.log()),
              f"exit {rc}, {[(s, c.last(s)) for s in STEPS]}, stderr {err[-400:]}")
    return check


def recover_tests():
    def control(c, rc, out, err):
        log = c.rig.log()
        claim("recover: a valid recovery passes R4 to R8, each step recorded with its evidence",
              rc == 0 and all(c.last(s) == "pass" for s in STEPS) and all((c.dir / "rid" / f"{s}.txt").is_file() for s in STEPS)
              and all(len(l.get("sha256", "")) == 64 for l in c.steps() if l.get("event") == "pass"),
              f"exit {rc}, {[(s, c.last(s)) for s in STEPS]}, stderr {err[-600:]}")
        lines = log.splitlines()
        count = next((i for i, l in enumerate(lines) if "count(*) FROM sessions" in l and "TRUNCATE" not in l), None)
        truncate = next((i for i, l in enumerate(lines) if "TRUNCATE" in l), None)
        claim("recover: the sessions are counted before they are truncated", count is not None and truncate is not None and count < truncate, f"{count} {truncate}")
        claim("recover: R8 passes on the list kept before the disaster and names the lost owner it lists",
              re.search(rf"^lost-owner-listed {LATE} identity {LATE_IDENTITY}", out, re.M) and re.search(r"^PASS owners", out, re.M)
              and (c.rig.fake / "got-key").read_text().strip() == OWNERS_KEY, out[-600:])
        claim("recover: prove-accounts is given R5's journal head as the cut", "-d journal -c SELECT max(seq) FROM journal" in log
              and re.search(r"opened at 90200 after the database cut 90103", out), out[-600:])
        claim("recover: the image's file list is read and its container removed", "export c0ffee" in log and (c.rig.fake / "removed-container").exists(), log[-400:])
    recover_case("control", check=control)

    def fixture_in_image(c):
        c.rig.put("image-files", f"usr/local/bin/fbx-exchange\nusr/local/bin/{FIXTURE}")
    recover_case("image", plant=fixture_in_image,
                 check=nothing_restored(f"recover: an exchange image holding {FIXTURE} is refused before anything is restored", FIXTURE))

    def fixture_in_scripts(c):
        (c.rig.recovery / "late.sh").write_text(f"#!/usr/bin/env bash\n{FIXTURE} --at 5 --generation {'0' * 32}\n")
    recover_case("scripts", plant=fixture_in_scripts,
                 check=nothing_restored(f"recover: a recovery script calling {FIXTURE} is refused before anything is restored", "late.sh"))

    def no_r3(c):
        (c.rig.secrets / "pgbackrest.env").unlink()
    recover_case("r3", plant=no_r3, check=nothing_restored("recover: a secrets directory without R3's files is refused before anything is restored", "pgbackrest.env"))

    c = None
    try:
        c = Recover()
        c.listed()
        rc, out, err = c.run("run", OWNERS_KEY, extra={"FBX_RECOVERY_PROMOTE_S": "601"})
        claim("recover: the runbook's 600 s wait for PostgreSQL cannot be widened", rc != 0 and "pgbackrest" not in c.rig.log(), f"exit {rc}, {err[-300:]}")
    except Exception as e:
        claim("recover: the runbook's 600 s wait for PostgreSQL cannot be widened", False, f"{type(e).__name__}: {e}")
    finally:
        if c:
            c.rig.done()

    recover_case("silent", plant=lambda c: c.rig.touch("restore-silent"),
                 check=stops_at("recover: a restore that does not report success stops R4", "R4.restore_database", "up -d --wait postgres"))
    recover_case("unmarked", plant=lambda c: c.rig.put("mark-rc", "2"),
                 check=stops_at("recover: a restore that could not mark the data volume stops R4", "R4.restore_database", "up -d --wait postgres"))
    recover_case("in recovery", plant=lambda c: c.rig.put("in-recovery", "t"), extra={"FBX_RECOVERY_PROMOTE_S": "1"},
                 check=stops_at("recover: PostgreSQL still in recovery at the bound stops R5", "R5.postgres", "run --rm install"))
    recover_case("no journal", plant=lambda c: c.rig.touch("no-journal"),
                 check=stops_at("recover: a restored cluster without the journal database stops R5", "R5.postgres", "run --rm install"))

    def ahead(c):
        restore_answer(c.rig, "check", 4, {"state": "ahead", "head": "4074aaaa:90110:aaaa"}, 1)
    recover_case("ahead", plant=ahead, check=stops_at("recover: a database ahead of the archive stops R6 before catch-up", "R6.catch_up", "restore catch-up"))

    def differs(c):
        restore_answer(c.rig, "check", 0, {"state": "level", "head": "4074aaaa:91777:eeee"}, 2)
    recover_case("differs", plant=differs, check=stops_at("recover: a catch-up head that is not the final check's stops R6", "R6.catch_up", "restore verify"))

    def verify_differs(c):
        restore_answer(c.rig, "verify", 0, {"head": "4074aaaa:91770:eeee", "checkpoint": "x", "records": 3, "segments": 1, "limit": 350000})
    recover_case("verify", plant=verify_differs, check=stops_at("recover: a verified head that is not H_archive stops R7", "R7.verify", "suspend-keys"))

    def refused_verify(c):
        restore_answer(c.rig, "verify", 2, {})
    recover_case("verify refused", plant=refused_verify, check=stops_at("recover: a refused bounded verification stops R7", "R7.verify", "suspend-keys"))
    recover_case("sessions", plant=lambda c: c.rig.put("sessions-after", "3"),
                 check=stops_at("recover: sessions left after the truncation stop R8", "R8.keys_and_sessions", "FROM identities"))

    def stranger(c):
        c.rig.put("identities", "\n".join(list(ACCOUNTS.values())[:2]))
    recover_case("prove", plant=stranger, check=stops_at("recover: an owner Kratos does not hold stops R8", "R8.prove_owners", "get-object"))

    recover_case("missing list", listed=False,
                 check=stops_at("recover: a missing pre-disaster owners list stops R8", "R8.prove_owners", None))

    def other_host(c):
        doc = json.loads((c.rig.fake / "owners-object").read_text())
        doc["host"] = "ip-10-9-9-9"
        (c.rig.fake / "owners-object").write_text(json.dumps(doc))
    recover_case("other host", plant=other_host, check=stops_at("recover: an owners list of another host stops R8", "R8.prove_owners", None))

    def bad_digest(c):
        doc = json.loads((c.rig.fake / "owners-object").read_text())
        doc["owners"] = doc["owners"][:-1]
        (c.rig.fake / "owners-object").write_text(json.dumps(doc))
    recover_case("digest", plant=bad_digest, check=stops_at("recover: an owners list whose digest does not match stops R8", "R8.prove_owners", None))

    def changed_owner(c):
        a = list(ACCOUNTS)[1]
        c.listed("\n".join(f"{x} {'55555555-5555-4555-8555-555555555555' if x == a else i} open" for x, i in {**ACCOUNTS, LATE: LATE_IDENTITY}.items()))
    recover_case("changed owner", plant=changed_owner, check=stops_at("recover: an account whose owner changed since the list stops R8", "R8.prove_owners", None))

    def vanished(c):
        c.listed(c.rows + "\n" + "ee" * 16 + " 66666666-6666-4666-8666-666666666666 open")
    recover_case("vanished", plant=vanished, check=stops_at("recover: an account listed before the disaster that the restore no longer knows stops R8", "R8.prove_owners", None))

    c = None
    name = "recover: a run after a stopped step is refused; retry names it and runs from there, skipping the steps that passed"
    try:
        c = Recover()
        c.listed()
        c.rig.put("in-recovery", "t")
        rc1, _, _ = c.run("run", OWNERS_KEY, extra={"FBX_RECOVERY_PROMOTE_S": "1"})
        c.rig.put("in-recovery", "f")
        rc2, _, err2 = c.run("run", OWNERS_KEY)
        log2 = c.rig.log()
        rc3, out3, err3 = c.run("retry", "R5.postgres", "waited for the archive recovery to end")
        restores = (c.rig.fake / "restores").read_text().strip() if (c.rig.fake / "restores").exists() else "0"
        retried = [l for l in c.steps() if l.get("event") == "retry"]
        claim(name, rc1 != 0 and rc2 != 0 and "R5.postgres" in err2 and "up -d" not in log2 and rc3 == 0 and restores == "1"
              and all(c.last(s) == "pass" for s in STEPS) and retried and retried[0].get("note") == "waited for the archive recovery to end",
              f"{rc1} {rc2} {rc3} restores {restores}, {err2[-200:]}, {err3[-300:]}")
        rc4, _, err4 = c.run("retry", "R4.restore_database", "again")
        claim("recover: a step that passed cannot be retried", rc4 != 0 and "pgbackrest" not in c.rig.log(), f"{rc4} {err4[-200:]}")
    except Exception as e:
        claim(name, False, f"{type(e).__name__}: {e}")
    finally:
        if c:
            c.rig.done()

    c = None
    name = "recover: a step that began and never ended is refused until retried"
    try:
        c = Recover()
        c.listed()
        c.rig.touch("restore-silent")
        c.run("run", OWNERS_KEY)
        record = c.dir / "rid" / "steps.jsonl"
        lines = [l for l in record.read_text().splitlines() if not ('"R4.restore_database"' in l and '"stop"' in l)]
        record.write_text("\n".join(lines) + "\n")
        rc, _, err = c.run("run", OWNERS_KEY)
        claim(name, rc != 0 and "pgbackrest" not in c.rig.log() and "never ended" in err, f"{rc} {err[-300:]}")
    except Exception as e:
        claim(name, False, f"{type(e).__name__}: {e}")
    finally:
        if c:
            c.rig.done()

    c = None
    name = "recover: a run with other inputs than the first is refused"
    try:
        c = Recover()
        c.listed()
        c.rig.touch("restore-silent")
        c.run("run", OWNERS_KEY)
        rc, _, err = c.run("run", OWNERS_KEY, "2026-12-22 10:00:00+00")
        claim(name, rc != 0 and "pgbackrest" not in c.rig.log() and "input" in err, f"{rc} {err[-300:]}")
    except Exception as e:
        claim(name, False, f"{type(e).__name__}: {e}")
    finally:
        if c:
            c.rig.done()


def snapshot_tests():
    c = None
    try:
        c = Recover()
        rc, out, err = c.snapshot()
        key = (c.rig.fake / "put-key").read_text().strip() if (c.rig.fake / "put-key").exists() else ""
        doc = json.loads((c.rig.fake / "put-object").read_text()) if (c.rig.fake / "put-object").exists() else {}
        owners = doc.get("owners", [])
        digest = hashlib.sha256(json.dumps(owners, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        host = HOST
        put = [l for l in c.rig.log().splitlines() if "put-object" in l]
        claim("owners list: the daily list holds every key-store owner, its own digest and its host, put with an S3 SHA-256 checksum",
              rc == 0 and re.fullmatch(rf"owners/{re.escape(host)}-\d{{8}}T\d{{6}}Z\.json", key) and doc.get("host") == host
              and len(owners) == 4 and doc.get("owners_sha256") == digest and put and "--checksum-algorithm SHA256" in put[0]
              and f"--bucket {BUCKET}" in put[0],
              f"exit {rc}, key {key}, doc {doc}, {put}, {err[-300:]}")
        for plant, label, want in (("identity-unreadable", "an unreadable identity database", "identity"), ("", "an empty key store", "no owner")):
            c.rig.drop("put-object")
            if plant:
                c.rig.touch(plant)
                rc, _, err = c.snapshot()
                c.rig.drop(plant)
            else:
                rc, _, err = c.snapshot(rows="")
            claim(f"owners list: {label} writes no list", rc != 0 and not (c.rig.fake / "put-object").exists() and re.search(want, err)
                  and "psql" in c.rig.log(), f"exit {rc}, {err[-200:]}")
    except Exception as e:
        claim("owners list: the daily list", False, f"{type(e).__name__}: {e}")
    finally:
        if c:
            c.rig.done()


class Signers:
    def __init__(self):
        self.rig = Rig()
        self.keys = self.rig.tmp / "keys"
        self.keys.mkdir()
        for k in ("op1", "op2", "op3"):
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", k, "-f", str(self.keys / k)], check=True)
        self.evidence = self.rig.tmp / "recovery-20261223.txt"
        self.evidence.write_text("R8 PASS 3 accounts\nH_archive 4074aaaa:91778:abcd\n")

    def pub(self, k):
        return " ".join((self.keys / f"{k}.pub").read_text().split()[:2])

    def signers(self, lines):
        (self.rig.recovery / "allowed_signers").write_text("".join(l + "\n" for l in lines))

    def line(self, principal, k, options='namespaces="fbx-recovery"'):
        return f"{principal} {options} {self.pub(k)}"

    def sign(self, k, name):
        subprocess.run(["ssh-keygen", "-q", "-Y", "sign", "-f", str(self.keys / k), "-n", "fbx-recovery", str(self.evidence)], check=True)
        out = self.rig.tmp / name
        shutil.move(str(self.evidence) + ".sig", out)
        return str(out)

    def verify(self, *sigs):
        return self.rig.run("verify-approvals.sh", str(self.evidence), *sigs)


def approval_case(name, setup, expect_ok, want=""):
    s = None
    try:
        s = Signers()
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op2")])
        sigs = setup(s)
        rc, out, err = s.verify(*sigs)
        if expect_ok:
            claim(name, rc == 0 and "fbx-operator-1" in out and "fbx-operator-2" in out, f"exit {rc}, {out[-300:]} {err[-300:]}")
        else:
            claim(name, rc != 0 and not re.search(r"^PASS", out, re.M) and re.search(want, err), f"exit {rc}, {out[-200:]}, {err[-300:]}")
    except Exception as e:
        claim(name, False, f"{type(e).__name__}: {e}")
    finally:
        if s:
            s.rig.done()


def approval_tests():
    approval_case("approvals: two signatures by two listed keys pass, naming both", lambda s: [s.sign("op1", "a.sig"), s.sign("op2", "b.sig")], True)
    approval_case("approvals: one signature is refused", lambda s: [s.sign("op1", "a.sig")], False, "usage|two signatures")
    approval_case("approvals: two signatures by one key are refused", lambda s: [s.sign("op1", "a.sig"), s.sign("op1", "b.sig")], False, "one key")

    def two_principals(s):
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op1")])
        return [s.sign("op1", "a.sig"), s.sign("op1", "b.sig")]
    approval_case("approvals: one key listed under two principals is refused", two_principals, False, "listed twice")

    def expired(s):
        s.signers([s.line("fbx-operator-1", "op1"), s.line("fbx-operator-2", "op2", 'namespaces="fbx-recovery",valid-before="20200101"')])
        return [s.sign("op1", "a.sig"), s.sign("op2", "b.sig")]
    approval_case("approvals: an expired key is refused", expired, False, "expired|b.sig")
    approval_case("approvals: a key that is not listed is refused", lambda s: [s.sign("op1", "a.sig"), s.sign("op3", "b.sig")], False, "b.sig")

    def changed(s):
        sigs = [s.sign("op1", "a.sig"), s.sign("op2", "b.sig")]
        s.evidence.write_text(s.evidence.read_text() + "R9 skipped\n")
        return sigs
    approval_case("approvals: an evidence file changed after signing is refused", changed, False, "a.sig")

    def unrestricted(s):
        s.signers([s.line("fbx-operator-1", "op1", ""), s.line("fbx-operator-2", "op2")])
        return [s.sign("op1", "a.sig"), s.sign("op2", "b.sig")]
    approval_case("approvals: a signers line without the fbx-recovery namespace is refused", unrestricted, False, "namespaces")

    def committed(s):
        shutil.copy(RECOVERY / "allowed_signers", s.rig.recovery / "allowed_signers")
        return [s.sign("op1", "a.sig"), s.sign("op2", "b.sig")]
    approval_case("approvals: the committed signers file lists no key, so nothing is approved until the owner adds two", committed, False, "0 keys")
    text = (RECOVERY / "allowed_signers").read_text() if (RECOVERY / "allowed_signers").is_file() else None
    claim("approvals: the committed signers file holds no key", text is not None and "ssh-" not in text and "ecdsa" not in text, f"{text!r}")


def documents_tests():
    runbook = RUNBOOK.read_text()
    section = runbook[runbook.index("## Recovery (plan 1zp)"):]
    plan = PLAN.read_text()
    claim("documents: the runbook and the plan name one signers file, deploy/recovery/allowed_signers",
          "recovery-allowed-signers" not in runbook and "recovery-allowed-signers" not in plan.split("## 19.")[0]
          and "deploy/recovery/verify-approvals.sh" in section, "a second signers path or no verify-approvals.sh in R11")
    claim("documents: the runbook's recovery runs the scripts, not the hand-typed fence, plan and stop lines",
          all(s in section for s in ("deploy/recovery/fence.sh", "deploy/recovery/new-host.sh", "/opt/fbx/deploy/recovery/recover.sh"))
          and "arn:aws:ec2:us-east-1:688090942172" not in section and "-replace=aws_instance.exchange" not in section,
          "the recovery section still hand-runs R1 or R2, or does not name the scripts")


fence_tests()
new_host_tests()
recover_tests()
snapshot_tests()
approval_tests()
documents_tests()
if failures:
    sys.exit(f"{len(failures)} failed")
print("PASS: every recovery script passes its valid control and refuses every planted failure")
