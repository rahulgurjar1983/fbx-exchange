import base64
import hashlib
import importlib.util
import json
import os
import secrets
import shutil
import stat
import subprocess
import sys
import tempfile
import urllib.parse
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
DERIVE = AWS / "ses-smtp-password.py"
KEY_SCRIPT = AWS / "ses-smtp-key.sh"
KEY_ID = "AKIA" + "Q" * 16
results = []


def fail(message):
    sys.exit(f"FAIL: {message}")


def check(number, name, problems):
    results.append((number, name, problems))


def openssl_hmac(key, message):
    r = subprocess.run(["openssl", "dgst", "-sha256", "-mac", "HMAC", "-macopt", f"hexkey:{key.hex()}", "-binary"],
                       input=message.encode(), capture_output=True, timeout=30, check=False)
    if r.returncode != 0 or len(r.stdout) != 32:
        fail(f"openssl dgst -mac HMAC exited {r.returncode}: {r.stderr[-300:]!r}")
    return r.stdout


def openssl_chain(secret, region):
    steps, key = [], ("AWS4" + secret).encode()
    for message in ("11111111", region, "ses", "aws4_request", "SendRawEmail"):
        key = openssl_hmac(key, message)
        steps.append(key)
    return steps, base64.b64encode(b"\x04" + steps[-1]).decode()


def throwaway_secret(want_escape):
    while True:
        secret = base64.b64encode(secrets.token_bytes(30)).decode()[:40]
        _, password = openssl_chain(secret, "us-east-1")
        if not want_escape or urllib.parse.quote(password, safe="") != password:
            return secret, password


def derive_module():
    if not DERIVE.is_file():
        return None
    spec = importlib.util.spec_from_file_location("ses_smtp_password", DERIVE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def derivation_steps():
    problems = []
    module = derive_module()
    if module is None:
        check("5.0a", "smtp_password_follows_the_aws_derivation_step_by_step", [f"{DERIVE.relative_to(ROOT)} does not exist"])
        return
    for region in ("us-east-1", "us-west-2"):
        for _ in range(3):
            secret, _ = throwaway_secret(False)
            want_steps, want = openssl_chain(secret, region)
            got_steps = module.chain(secret, region)
            if got_steps != want_steps:
                differ = [i + 1 for i in range(5) if i >= len(got_steps) or got_steps[i] != want_steps[i]]
                problems.append(f"{region}: the HMAC chain differs from openssl's at steps {differ}")
            if module.password(secret, region) != want:
                problems.append(f"{region}: the password is not base64 of version 0x04 and the last step")
    check("5.0a", "smtp_password_follows_the_aws_derivation_step_by_step", problems)


def key_json(secret):
    return json.dumps({"AccessKey": {"UserName": "fbx-pilot-ses-smtp", "AccessKeyId": KEY_ID, "Status": "Active",
                                      "SecretAccessKey": secret, "CreateDate": "2026-11-23T00:00:00+00:00"}})


def mode(path):
    return stat.S_IMODE(os.stat(path).st_mode)


def smtp_file(path, password):
    held = yaml.safe_load(Path(path).read_text())
    want = f"smtp://{KEY_ID}:{urllib.parse.quote(password, safe='')}@email-smtp.us-east-1.amazonaws.com:587/"
    uri = (held or {}).get("courier", {}).get("smtp", {}).get("connection_uri")
    return uri == want and set(held) == {"courier"} and set(held["courier"]) == {"smtp"} and set(held["courier"]["smtp"]) == {"connection_uri"}


def derivation_file():
    problems = []
    if not DERIVE.is_file():
        check("5.0b", "smtp_file_is_0600_url_encoded_and_printed_nowhere", [f"{DERIVE.relative_to(ROOT)} does not exist"])
        return
    secret, password = throwaway_secret(True)
    with tempfile.TemporaryDirectory() as tmp:
        out, digest = Path(tmp) / "pilot-ses-smtp.yml", Path(tmp) / "pilot-ses-key.sha256"
        for attempt in ("first", "rotation"):
            r = subprocess.run([sys.executable, "-I", str(DERIVE), str(out), "--sha256", str(digest)], input=key_json(secret),
                               capture_output=True, text=True, timeout=60, check=False)
            said = r.stdout + r.stderr
            if r.returncode != 0:
                problems.append(f"{attempt}: ses-smtp-password.py exited {r.returncode}: {r.stderr[-300:]}")
                continue
            if secret in said or password in said or urllib.parse.quote(password, safe="") in said:
                problems.append(f"{attempt}: ses-smtp-password.py printed a secret")
            if r.stdout.strip() != "written":
                problems.append(f"{attempt}: ses-smtp-password.py printed {r.stdout.strip()!r}, not 'written'")
            if not out.is_file() or mode(out) != 0o600 or not smtp_file(out, password):
                problems.append(f"{attempt}: the SMTP file is not 0600 holding only the URL-encoded SES URI on 587")
            if not digest.is_file() or mode(digest) != 0o600 or digest.read_text().strip() != hashlib.sha256(secret.encode()).hexdigest():
                problems.append(f"{attempt}: the key's SHA-256 file is not 0600 holding the raw key's hash")
            secret, password = throwaway_secret(True)
        leftovers = sorted(p.name for p in Path(tmp).iterdir() if p.name not in ("pilot-ses-smtp.yml", "pilot-ses-key.sha256"))
        if leftovers:
            problems.append(f"ses-smtp-password.py left {leftovers}")
        r = subprocess.run([sys.executable, "-I", str(DERIVE), str(out), "--sha256", str(digest)], input="not json",
                           capture_output=True, text=True, timeout=60, check=False)
        if r.returncode == 0:
            problems.append("ses-smtp-password.py accepted input that is not create-access-key output")
    check("5.0b", "smtp_file_is_0600_url_encoded_and_printed_nowhere", problems)


FAKE_AWS = """#!/usr/bin/env bash
printf 'aws %s\\n' "$*" >> "$FAKE_LOG"
case "$*" in
  "sts get-caller-identity --query Account --output text") echo "$FAKE_ACCOUNT" ;;
  "iam create-access-key --user-name fbx-pilot-ses-smtp --output json") [ -n "${FAKE_CREATE_FAILS:-}" ] && exit 254; cat "$FAKE_KEY" ;;
  *) exit 2 ;;
esac
"""
FAKE_SHRED = """#!/usr/bin/env bash
printf 'shred %s\\n' "$*" >> "$FAKE_LOG"
exec "$REAL_SHRED" "$@"
"""


def key_script():
    problems = []
    if not KEY_SCRIPT.is_file():
        check("5.0c", "smtp_key_script_shreds_the_raw_key_and_prints_only_written", [f"{KEY_SCRIPT.relative_to(ROOT)} does not exist"])
        return
    real_shred = shutil.which("shred")
    if real_shred is None:
        fail("shred is required")
    secret, password = throwaway_secret(True)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        bin_, config, scratch = tmp / "bin", tmp / "config", tmp / "scratch"
        for d in (bin_, config, scratch):
            d.mkdir()
        (bin_ / "aws").write_text(FAKE_AWS)
        (bin_ / "shred").write_text(FAKE_SHRED)
        for f in bin_.iterdir():
            f.chmod(0o755)
        (tmp / "key.json").write_text(key_json(secret))
        (tmp / "bad.json").write_text("not json")
        log = tmp / "log"

        def run(account, **extra):
            log.write_text("")
            env = {**os.environ, "PATH": f"{bin_}:{os.environ['PATH']}", "FAKE_LOG": str(log), "FAKE_ACCOUNT": account,
                   "FAKE_KEY": str(tmp / "key.json"), "REAL_SHRED": real_shred, "FBX_PILOT_CONFIG": str(config),
                   "TMPDIR": str(scratch), **extra}
            return subprocess.run(["bash", str(KEY_SCRIPT)], env=env, capture_output=True, text=True, timeout=120, check=False)

        r = run("361248982964")
        if r.returncode == 0 or "not the pilot's 688090942172" not in r.stderr:
            problems.append(f"with the management account's credentials the script exited {r.returncode} without saying why")
        if "create-access-key" in log.read_text():
            problems.append("with the management account's credentials the script made a key")

        r = run("688090942172")
        said = r.stdout + r.stderr
        if r.returncode != 0:
            problems.append(f"the script exited {r.returncode}: {r.stderr[-300:]}")
        if secret in said or password in said or urllib.parse.quote(password, safe="") in said:
            problems.append("the script printed a secret")
        words = r.stdout.split()
        if not words or words[0] != "written":
            problems.append(f"the script did not print 'written' first: {r.stdout!r}")
        named = Path((config / "pilot-ses-key.dir").read_text().strip()) if (config / "pilot-ses-key.dir").is_file() else None
        if named is None or str(named) not in r.stdout:
            problems.append("the script did not record and print its private directory")
        elif named.exists():
            problems.append(f"the private directory {named} is still there")
        elif not str(named).startswith(str(scratch)):
            problems.append(f"the private directory {named} was not made by mktemp -d")
        shredded = [l for l in log.read_text().splitlines() if l.startswith("shred ")]
        if len(shredded) != 1 or "-u" not in shredded[0].split():
            problems.append(f"the raw key file was not removed with shred -u: {shredded}")
        smtp = config / "pilot-ses-smtp.yml"
        if not smtp.is_file() or mode(smtp) != 0o600 or not smtp_file(smtp, password):
            problems.append("the SMTP file is not 0600 holding the derived URI")
        if list(scratch.iterdir()):
            problems.append(f"the script left {sorted(p.name for p in scratch.iterdir())} in the temporary directory")

        for case, extra in (("a failed create-access-key", {"FAKE_CREATE_FAILS": "1"}),
                            ("a derivation that fails", {"FAKE_KEY": str(tmp / "bad.json")})):
            before = smtp.read_bytes()
            r = run("688090942172", **extra)
            if r.returncode == 0:
                problems.append(f"after {case} the script exited 0")
            if list(scratch.iterdir()):
                problems.append(f"after {case} the script left {sorted(p.name for p in scratch.iterdir())}")
            if smtp.read_bytes() != before:
                problems.append(f"after {case} the SMTP file changed")
    check("5.0c", "smtp_key_script_shreds_the_raw_key_and_prints_only_written", problems)


CHECKS = [derivation_steps, derivation_file, key_script]


def main():
    for tool in ("openssl", "bash"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    for run in CHECKS:
        run()
    failed = 0
    for number, name, problems in results:
        if problems:
            failed += 1
            print(f"FAIL {number} {name}: {'; '.join(problems)}")
        else:
            print(f"PASS {number} {name}")
    if failed or len(results) != len(CHECKS):
        sys.exit(1)


if __name__ == "__main__":
    main()
