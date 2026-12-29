import os
import subprocess
import sys
import tempfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "deploy" / "aws" / "release-tf.sh"
PROVIDER = "arn:aws:iam::688090942172:oidc-provider/token.actions.githubusercontent.com"
TERRAFORM = """#!/usr/bin/env bash
echo "$*" >> "$FAKE/log"
case "$*" in
  *" state list") case "$(cat "$FAKE/state")" in
      NONE) echo "No state file was found!" >&2; exit 1 ;;
      BROKEN) echo "Error: Failed to load state: AccessDenied" >&2; exit 1 ;;
      *) cat "$FAKE/state" ;;
    esac ;;
esac
"""
AWS = """#!/usr/bin/env bash
case "$*" in
  "sts get-caller-identity "*) cat "$FAKE/account" ;;
  "iam list-open-id-connect-providers "*) cat "$FAKE/providers" ;;
  *) exit 2 ;;
esac
"""


def main():
    problems = []
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        for d in ("bin", "fake", "config"):
            (tmp / d).mkdir()
        for name, text in (("terraform", TERRAFORM), ("aws", AWS)):
            (tmp / "bin" / name).write_text(text)
            (tmp / "bin" / name).chmod(0o755)
        fake = tmp / "fake"

        def go(command, state, providers="None", account="688090942172"):
            for name, text in (("state", state), ("providers", providers), ("account", account), ("log", "")):
                (fake / name).write_text(text + ("\n" if text else ""))
            env = {**os.environ, "PATH": f"{tmp / 'bin'}:{os.environ['PATH']}", "FAKE": str(fake), "FBX_PILOT_CONFIG": str(tmp / "config")}
            r = subprocess.run(["bash", str(SCRIPT), command], env=env, capture_output=True, text=True, timeout=60, check=False)
            return r.returncode, r.stdout + r.stderr, (fake / "log").read_text()

        for what, state, providers, want in (
                ("the first run, with no state file yet", "NONE", "None", "true"),
                ("the first run in an account that holds the provider", "NONE", PROVIDER, "false"),
                ("a later run whose state holds the provider", "aws_iam_openid_connect_provider.github[0]", PROVIDER, "true"),
                ("a later run whose state was told to leave the account's provider alone", "aws_iam_role.images", PROVIDER, "false")):
            rc, out, log = go("plan", state, providers)
            if rc != 0 or f" plan -input=false -var make_provider={want} -out=" not in log:
                problems.append(f"{what} should plan with make_provider={want}: {rc} {out} {log}")
        rc, out, log = go("plan", "BROKEN")
        if rc == 0 or "AccessDenied" not in out or " plan " in log:
            problems.append(f"a state that cannot be read is no empty state and should stop the plan with its error: {rc} {out} {log}")
        rc, out, log = go("apply", "NONE")
        if rc != 0 or not log.splitlines()[-1].endswith("apply -input=false " + str(tmp / "config" / "release.plan")):
            problems.append(f"apply should take the saved plan alone: {rc} {out} {log}")
        rc, out, log = go("plan", "NONE", account="361248982964")
        if rc == 0 or log:
            problems.append(f"another account's credentials should be refused before Terraform runs: {rc} {out} {log}")
    for p in problems:
        print(f"FAIL release_tf: {p}")
    if problems:
        sys.exit(1)
    print("PASS release_tf: release-tf.sh plans on the very first run too, keeps a provider the account already holds, stops on a state it cannot read, applies the saved plan alone and refuses another account")


if __name__ == "__main__":
    main()
