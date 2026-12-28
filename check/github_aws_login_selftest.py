import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "deploy" / "aws" / "github-aws-login.sh"
SECRETS = ("ASIAEXAMPLEKEY000001", "secret/example/key", "session-token-example", "jwt.example.token", "request-token-example")
FAKES = {
    "curl": """#!/usr/bin/env bash
while [ "$#" -gt 0 ]; do case "$1" in --config) cp "$2" "$FAKE/request" ;; -o) out="$2" ;; esac; shift; done
[ ! -e "$FAKE/no-token" ] || { echo "curl: (22) 403 request-token-example" >&2; exit 22; }
printf '{"count": 1, "value": "jwt.example.token"}' > "$out"
""",
    "aws": """#!/usr/bin/env bash
printf '%s\\n' "$*" > "$FAKE/aws"
file="$(sed -nE 's/.*--web-identity-token file:\\/\\/([^ ]+).*/\\1/p' <<<"$*")"; cp "$file" "$FAKE/jwt"
[ ! -e "$FAKE/denied" ] || { echo "An error occurred (AccessDenied) when calling the AssumeRoleWithWebIdentity operation: jwt.example.token" >&2; exit 254; }
printf '{"Credentials": {"AccessKeyId": "ASIAEXAMPLEKEY000001", "SecretAccessKey": "secret/example/key", "SessionToken": "session-token-example"}}'
""",
}


class Rig:
    def __init__(self, tmp, name):
        self.home, self.fake, self.bin = (tmp / name / d for d in ("home", "fake", "bin"))
        for d in (self.home, self.fake, self.bin):
            d.mkdir(parents=True)
        for tool, text in FAKES.items():
            (self.bin / tool).write_text(text)
            (self.bin / tool).chmod(0o755)

    def go(self, *args, **env):
        given = {"PATH": f"{self.bin}:{os.environ['PATH']}", "HOME": str(self.home), "FAKE": str(self.fake), "GITHUB_ACTIONS": "true", "GITHUB_RUN_ID": "42",
                 "ACTIONS_ID_TOKEN_REQUEST_URL": "https://actions.example.invalid/token?api-version=2.0", "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "request-token-example", **env}
        r = subprocess.run(["bash", str(SCRIPT), *args], env={k: v for k, v in given.items() if v is not None}, capture_output=True, text=True, timeout=60, check=False)
        return r.returncode, r.stdout, r.stderr


def main():
    problems = []
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        r = Rig(tmp, "good")
        rc, out, err = r.go("fbx-pilot-images")
        shown = "\n".join(l for l in (out + err).splitlines() if not l.startswith("::add-mask::"))
        masked = [l.removeprefix("::add-mask::") for l in out.splitlines() if l.startswith("::add-mask::")]
        held = r.home / ".aws" / "credentials"
        if rc != 0 or masked != list(SECRETS[:3]) or any(s in shown for s in SECRETS):
            problems.append(f"the login should mask the three keys and show no secret: {rc} {masked} {shown}")
        if not held.is_file() or held.stat().st_mode & 0o077 or held.read_text().splitlines()[0] != "[fbx-pilot]" or not all(s in held.read_text() for s in SECRETS[:3]):
            problems.append("the credentials should be the profile fbx-pilot in a file only this user reads")
        said = (r.fake / "aws").read_text() if (r.fake / "aws").exists() else ""
        if "--role-arn arn:aws:iam::688090942172:role/fbx-pilot-images " not in said or "--duration-seconds 3600" not in said or any(s in said for s in SECRETS) or (r.fake / "jwt").read_text() != "jwt.example.token":
            problems.append(f"the role should be asked for by name for an hour, the token handed over in a file, never as an argument: {said}")
        if "audience=sts.amazonaws.com" not in (r.fake / "request").read_text():
            problems.append("GitHub should be asked for a token AWS alone takes")
        if any(p for p in Path(tempfile.gettempdir()).glob("tmp.*/jwt") if p.read_text() == "jwt.example.token"):
            problems.append("the identity token was left on the disk")
        rc, out, err = r.go("fbx-pilot-images")
        if rc == 0 or "already holds AWS credentials" not in err:
            problems.append(f"a box that holds credentials, such as the owner's, should be refused: {rc} {err}")
        for name, plant, env, args, says in (
                ("denied", "denied", {}, ("fbx-pilot-images",), "AWS did not give this job the role fbx-pilot-images (AccessDenied)"),
                ("no-token", "no-token", {}, ("fbx-pilot-images",), "GitHub gave no identity token"),
                ("no-permission", None, {"ACTIONS_ID_TOKEN_REQUEST_URL": None}, ("fbx-pilot-images",), "no id-token: write"),
                ("at-home", None, {"GITHUB_ACTIONS": None}, ("fbx-pilot-images",), "AWS_PROFILE=fbx-pilot"),
                ("other-role", None, {}, ("OrganizationAccountAccessRole",), "usage")):
            x = Rig(tmp, name)
            if plant:
                (x.fake / plant).touch()
            rc, out, err = x.go(*args, **env)
            if rc == 0 or says not in err or any(s in out + err for s in SECRETS) or (x.home / ".aws" / "credentials").exists():
                problems.append(f"{name}: the login should stop with '{says}', no secret shown and no credentials written: {rc} {out} {err}")
    for p in problems:
        print(f"FAIL github_aws_login: {p}")
    if problems:
        sys.exit(1)
    print("PASS github_aws_login: a GitHub job takes a named pilot role for an hour with its identity token, masks the keys, writes them for one profile, shows no secret and refuses the owner's box")


if __name__ == "__main__":
    main()
