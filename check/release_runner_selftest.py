import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
BUCKET = "fbx-pilot-release-688090942172-us-east-1-an"
IP, INSTANCE, KEY, INVITE = "192.0.2.77", "i-0123456789abcdef0", "PRIVATE-KEY-EXAMPLE", "tester@example.invalid"
FAKE_AWS = """import fnmatch, json, os, shutil, sys
from pathlib import Path
fake = Path(os.environ["FAKE"])
args = sys.argv[1:]
with open(fake / "aws.log", "a") as f:
    f.write(json.dumps(args) + "\\n")
def local(p):
    return fake / "store" / p.removeprefix("s3://") if p.startswith("s3://") else Path(p)
if args[:2] == ["s3", "cp"]:
    rest, rules, flags = args[2:], [], set()
    paths = []
    while rest:
        a = rest.pop(0)
        if a in ("--exclude", "--include"):
            rules.append((a, rest.pop(0)))
        elif a.startswith("--"):
            flags.add(a)
        else:
            paths.append(a)
    src, dst = paths
    if (fake / "no-writes").exists() and dst.startswith("s3://"):
        sys.exit("upload failed: AccessDenied")
    blocked = fake / "blocked-upload"
    if blocked.exists() and dst.endswith(blocked.read_text()):
        (fake / "blocked-upload-attempted").touch()
        sys.exit("upload failed: AccessDenied")
    if "--recursive" not in flags:
        s = local(src)
        if not s.is_file():
            sys.exit(f"fatal error: {src} does not exist")
        local(dst).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(s, local(dst))
        sys.exit(0)
    s = local(src)
    for p in sorted(s.rglob("*")) if s.is_dir() else []:
        rel = str(p.relative_to(s))
        keep = True
        for kind, pattern in rules:
            if fnmatch.fnmatchcase(rel, pattern):
                keep = kind == "--include"
        if p.is_file() and keep:
            (local(dst) / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(p, local(dst) / rel)
elif args[:2] == ["s3", "ls"]:
    d = local(args[2])
    names = sorted(d.iterdir()) if d.is_dir() else []
    for p in names:
        print(f"                           PRE {p.name}/" if p.is_dir() else f"2026-12-28 20:00:00        100 {p.name}")
    sys.exit(0 if names else 1)
elif args[:2] == ["sts", "get-caller-identity"]:
    print((fake / "account").read_text().strip())
elif args[:2] == ["ec2", "describe-instances"]:
    print("%s")
else:
    sys.exit(f"fake aws: {args}")
""" % INSTANCE
PYTHON = """#!/usr/bin/env bash
if [ "$1 $2" = "-m venv" ]; then
  mkdir -p "$3/bin"
  printf '#!/usr/bin/env bash\\necho "pip $*" >> "$FAKE/pip.log"\\n' > "$3/bin/pip"
  chmod 755 "$3/bin/pip"
  exit 0
fi
exec %s "$@"
""" % sys.executable
SSH = """#!/usr/bin/env bash
printf '%s\\n' "$*" >> "$FAKE/ssh.log"
[ ! -e "$FAKE/no-tunnel" ] || { echo "ssh: connect to host 192.0.2.77 port 22" >&2; exit 255; }
"""
LOGIN = """#!/usr/bin/env bash
echo "$1" >> "$FAKE/login"
[ ! -e "$FAKE/no-role" ] || exit 1
mkdir -p "$HOME/.aws"
printf '[fbx-pilot]\\naws_access_key_id = ASIAEXAMPLE\\n' > "$HOME/.aws/credentials"
"""
DEPLOY = """#!/usr/bin/env bash
c="$HOME/.config/fbx"
{
  echo "profile=$AWS_PROFILE outputs=$(bash "$(dirname "$0")/pilot-tf.sh" output -raw exchange_public_ip) token=${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-none} shown=$FBX_SHOWN_LOGS"
  echo "key=$(stat -c %a "$c/try-host-ssh") rollouts=$(cd "$c" && ls -d pilot-rollout-auto-*.jsonl 2>/dev/null | tr '\\n' ' ')checks=$(tr '\\n' ' ' < "$HOME/.local/state/fbx-deploy/late-checks" 2>/dev/null)"
  sed 's/^/ssh: /' "$HOME/.ssh/config"
} >> "$FAKE/deploy"
id="auto-$(cat "$FAKE/id")"
echo '{"step":"U1"}' > "$c/pilot-rollout-$id.jsonl"
mkdir -p "$c/pilot-rollout-$id/before"
echo before > "$c/pilot-rollout-$id/before/settings.txt"
cat "$c/pilot-page-releases.jsonl" 2>/dev/null | sed "s/^/pages: /" >> "$FAKE/deploy"
echo "page $id" >> "$c/pilot-page-releases.jsonl"
echo "full log" > "$HOME/.local/state/fbx-deploy/$id.log"
echo "$id" >> "$HOME/.local/state/fbx-deploy/late-checks"
echo "auto-deploy: PASS: stack rollout $id"
exit "$(cat "$FAKE/deploy-rc" 2>/dev/null || echo 0)"
"""


class Rig:
    def __init__(self, tmp):
        self.fake, self.bin, self.aws = tmp / "fake", tmp / "bin", tmp / "repo" / "deploy" / "aws"
        for d in (self.fake, self.bin, self.aws, tmp / "repo" / "check"):
            d.mkdir(parents=True)
        for name in ("release-runner.sh", "pilot-tf.sh"):
            shutil.copy(AWS / name, self.aws / name)
        (tmp / "repo" / "check" / "ci-deploy-requirements.txt").write_text("")
        for name, text in (("github-aws-login.sh", LOGIN), ("auto-deploy.sh", DEPLOY), ("pilot-feedback-watch.sh", '#!/usr/bin/env bash\necho watch >> "$FAKE/watch"\n')):
            (self.aws / name).write_text(text)
        (self.bin / "aws").write_text(f"#!{sys.executable} -I\n{FAKE_AWS}")
        (self.bin / "python3").write_text(PYTHON)
        (self.bin / "ssh").write_text(SSH)
        (self.bin / "terraform").write_text('#!/usr/bin/env bash\ncase "$*" in *" output -json") echo \'{"exchange_public_ip":{"value":"%s"}}\' ;; esac\n' % IP)
        for f in self.bin.iterdir():
            f.chmod(0o755)
        (self.fake / "account").write_text("688090942172\n")
        self.store = self.fake / "store" / BUCKET
        self.tmp = tmp
        self.homes = 0

    def owner(self):
        home = self.tmp / "owner"
        c = home / ".config" / "fbx"
        c.mkdir(parents=True)
        for name, text in (("try-host-ssh", KEY), ("pilot-invites", INVITE), ("pilot-exchange-known_hosts", f"{IP} ssh-ed25519 AAAA"), ("pilot-recovery-recipients", "age1x"),
                           ("pilot-ses-smtp.yml", "smtp"), ("pilot.tfvars", "alert_email"), ("try-host-operator-cidr", "192.0.2.1/32"), ("try-host-ssh.pub", "pub"), ("stripe.env", "OTHER-SECRET")):
            (c / name).write_text(text + "\n")
        for n in range(1, 5):
            (c / f"pilot-rollout-auto-2026122{n}.jsonl").write_text("{}\n")
            (c / f"pilot-rollout-auto-2026122{n}" / "after").mkdir(parents=True)
            (c / f"pilot-rollout-auto-2026122{n}" / "after" / "snapshots.txt").write_text(f"{n}\n")
        return home

    def go(self, command, home=None, **env):
        if home is None:
            self.homes += 1
            home = self.tmp / f"home-{self.homes}"
            home.mkdir()
        given = {"PATH": f"{self.bin}:{os.environ['PATH']}", "HOME": str(home), "FAKE": str(self.fake), "GITHUB_ACTIONS": "true", "GITHUB_REF": "refs/heads/main",
                 "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "request-token", "ACTIONS_ID_TOKEN_REQUEST_URL": "https://x.invalid", **env}
        r = subprocess.run(["bash", str(self.aws / "release-runner.sh"), command], env={k: v for k, v in given.items() if v is not None}, capture_output=True, text=True, timeout=120, check=False)
        return r.returncode, r.stdout + r.stderr, home

    def deploys(self):
        p = self.fake / "deploy"
        return p.read_text() if p.exists() else ""


def shown_problems(what, out):
    public = "\n".join(l for l in out.splitlines() if not l.startswith("::add-mask::"))
    return [f"{what}: the public log shows {word}: {public}" for word in (IP, INSTANCE, KEY, INVITE, "ASIAEXAMPLE", "request-token") if word in public]


def main():
    problems = []
    with tempfile.TemporaryDirectory() as t:
        r = Rig(Path(t))
        owner = r.owner()
        rc, out, _ = r.go("seed", owner)
        held = {str(p.relative_to(r.store)) for p in r.store.rglob("*") if p.is_file()}
        inputs = {p.removeprefix("inputs/") for p in held if p.startswith("inputs/")}
        if rc != 0 or inputs != {"try-host-ssh", "pilot-invites", "pilot-exchange-known_hosts", "pilot-recovery-recipients", "pilot-ses-smtp.yml", "pilot-outputs.json"}:
            problems.append(f"seed should put exactly the files a hosted release reads in the bucket: {rc} {sorted(inputs)} {out}")
        if {p for p in held if p.startswith("state/config/")} != {f"state/config/pilot-rollout-auto-2026122{n}{rest}" for n in (2, 3, 4) for rest in (".jsonl", "/after/snapshots.txt")}:
            problems.append(f"seed should bring the last three rollouts, so the late reading goes on: {sorted(held)}")
        (r.fake / "account").write_text("361248982964\n")
        rc, out, _ = r.go("seed", owner)
        if rc == 0 or "not the pilot's" not in out:
            problems.append(f"seed with another account's credentials should be refused: {rc} {out}")
        (r.fake / "account").write_text("688090942172\n")

        (r.fake / "id").write_text("20261229a")
        rc, out, home = r.go("run")
        seen = r.deploys()
        if rc != 0 or "auto-deploy: PASS: stack rollout auto-20261229a" not in out or (r.fake / "login").read_text().split() != ["fbx-pilot-release"]:
            problems.append(f"run should take the release role and run the deploy script: {rc} {out}")
        problems += shown_problems("a good run", out)
        for want in (f"profile=fbx-pilot outputs={IP} token=none shown=the release bucket, state/logs", "key=600 rollouts=pilot-rollout-auto-20261222.jsonl pilot-rollout-auto-20261223.jsonl pilot-rollout-auto-20261224.jsonl ",
                     f"ssh: Host {IP}", f"ssh:   ProxyCommand aws ec2-instance-connect open-tunnel --profile fbx-pilot --region us-east-1 --instance-id {INSTANCE}"):
            if want not in seen:
                problems.append(f"the deploy script should find '{want}': {seen}")
        ssh = (r.fake / "ssh.log").read_text().splitlines()
        if len(ssh) != 2 or "StrictHostKeyChecking=yes" not in ssh[0] or "ControlMaster=yes" not in ssh[0] or not ssh[1].startswith("-O exit"):
            problems.append(f"one checked connection should be opened through the tunnel and closed at the end: {ssh}")
        if "--require-hashes" not in (r.fake / "pip.log").read_text():
            problems.append("Ansible should come from its pinned hashes")
        if (home / ".config" / "fbx").exists() or (home / ".aws" / "credentials").exists() or (home / ".ssh" / "config").exists():
            problems.append("the job should leave no key, input or credentials behind")
        for want, text in (("state/config/pilot-rollout-auto-20261229a.jsonl", '{"step":"U1"}\n'), ("state/config/pilot-rollout-auto-20261229a/before/settings.txt", "before\n"), ("state/logs/auto-20261229a.log", "full log\n")):
            if not (r.store / want).is_file() or (r.store / want).read_text() != text:
                problems.append(f"the bucket should keep {want} after the job")
        if not (r.fake / "watch").exists():
            problems.append("the feedback watch should run after the deploy script")

        (r.fake / "id").write_text("20261229b")
        (r.fake / "deploy-rc").write_text("1")
        rc, out, _ = r.go("run")
        if rc != 1 or "rollouts=pilot-rollout-auto-20261223.jsonl pilot-rollout-auto-20261224.jsonl pilot-rollout-auto-20261229a.jsonl checks=auto-20261229a " not in r.deploys() or "pages: page auto-20261229a\n" not in r.deploys() \
                or not (r.store / "state/config/pilot-rollout-auto-20261229b.jsonl").is_file():
            problems.append(f"the next job should have the last one's records and state, and keep its own though the release failed: {rc} {r.deploys()[-600:]}")
        (r.fake / "deploy-rc").unlink()

        before = r.deploys()
        for name, plant, env, says in (("another ref", None, {"GITHUB_REF": "refs/heads/feature"}, "on main"), ("the owner's box", None, {"GITHUB_ACTIONS": None}, "hosted job"),
                                       ("no role", "no-role", {}, "no release role"), ("no tunnel", "no-tunnel", {}, "did not answer through the tunnel")):
            if plant:
                (r.fake / plant).touch()
            rc, out, _ = r.go("run", **env)
            if rc == 0 or says not in out or r.deploys() != before:
                problems.append(f"{name}: run should stop with '{says}' and release nothing: {rc} {out}")
            problems += shown_problems(name, out)
            if plant:
                (r.fake / plant).unlink()
        rc, out, _ = r.go("run", owner)
        if rc == 0 or r.deploys() != before or not (owner / ".config" / "fbx" / "try-host-ssh").exists():
            problems.append(f"run on the owner's box should be refused and delete nothing there: {rc} {out}")

        blocked = r.fake / "blocked-upload"
        attempted = r.fake / "blocked-upload-attempted"
        for rollout, suffix in (("20261229c", ".jsonl"), ("20261229d", "")):
            (r.fake / "id").write_text(rollout)
            record = f"state/config/pilot-rollout-auto-{rollout}"
            blocked.write_text(f"/{record}{suffix}")
            rc, out, _ = r.go("run")
            if not attempted.is_file() or rc != 1 or "did not all reach the release bucket" not in out:
                problems.append(f"one refused rollout upload ({'record' if suffix else 'attachments'}) must fail the job: {rc} {out}")
            if (r.store / f"{record}.jsonl").exists():
                problems.append("an incomplete rollout must not be offered to the next job")
            if not (r.store / f"state/logs/auto-{rollout}.log").is_file():
                problems.append("the run log must survive a refused rollout upload")
            problems += shown_problems("one refused rollout upload", out)
            attempted.unlink(missing_ok=True)
        blocked.unlink()

        (r.fake / "no-writes").touch()
        rc, out, _ = r.go("run")
        if rc != 1 or "did not all reach the release bucket" not in out:
            problems.append(f"a job whose records did not reach the bucket should fail and say so: {rc} {out}")
        problems += shown_problems("no writes", out)
    for p in problems:
        print(f"FAIL release_runner: {p}")
    if problems:
        sys.exit(1)
    print("PASS release_runner: seed puts exactly the files a hosted release reads in the private bucket; run takes them with the release role on main alone, reaches the host through the tunnel, "
          "shows no address, key or tester, hands each job's records to the next, keeps them when a release fails, refuses partial uploads, and refuses the owner's box")


if __name__ == "__main__":
    main()
