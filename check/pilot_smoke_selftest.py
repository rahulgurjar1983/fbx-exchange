import base64
import contextlib
import decimal
import hashlib
import http.server
import importlib.util
import json
import os
import re
import secrets
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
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
        check("5.0c", "smtp_key_script_shreds_the_raw_key_and_prints_only_its_key_hash_and_written", [f"{KEY_SCRIPT.relative_to(ROOT)} does not exist"])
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
        lines = r.stdout.splitlines()
        want = f"key_sha256 {hashlib.sha256(KEY_ID.encode()).hexdigest()}"
        if len(lines) != 2 or lines[0] != want or not lines[1].startswith("written "):
            problems.append(f"the script did not print the SHA-256 of its own key id and then 'written': {r.stdout!r}")
        if KEY_ID in said:
            problems.append("the script printed the access key id")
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

        (tmp / "short.json").write_text(key_json(secret[:-1]))
        r = run("688090942172", FAKE_KEY=str(tmp / "short.json"))
        if r.returncode == 0 or r.stdout.splitlines()[:1] != [want]:
            problems.append(f"a derivation that fails after the create did not still print the key's SHA-256 and exit non-zero: {r.returncode} {r.stdout!r}")
        for case, extra in (("a failed create-access-key", {"FAKE_CREATE_FAILS": "1"}),
                            ("a derivation that fails", {"FAKE_KEY": str(tmp / "bad.json")}),
                            ("a derivation that fails after the key's hash", {"FAKE_KEY": str(tmp / "short.json")})):
            before = smtp.read_bytes()
            r = run("688090942172", **extra)
            if r.returncode == 0:
                problems.append(f"after {case} the script exited 0")
            if list(scratch.iterdir()):
                problems.append(f"after {case} the script left {sorted(p.name for p in scratch.iterdir())}")
            if smtp.read_bytes() != before:
                problems.append(f"after {case} the SMTP file changed")
    check("5.0c", "smtp_key_script_shreds_the_raw_key_and_prints_only_its_key_hash_and_written", problems)


SMOKE = ROOT / "check" / "pilot_smoke.py"
HOST_SCRIPTS = ["pilot-smoke-invite.sh", "pilot-smoke-cleanup.sh", "pilot-reset-identity.sh", "pilot-kratos-admin.sh"]
FAKE_DOCKER = """#!/usr/bin/env bash
printf 'docker %s\\n' "$*" >> "$FAKE_LOG"
case "$1" in
  run) cat > /dev/null; printf 'HTTP/1.0 200 OK\\r\\nContent-Type: application/json\\r\\n\\r\\n[]' ;;
  *) exit 2 ;;
esac
"""


def smoke_module():
    if not SMOKE.is_file():
        return None
    spec = importlib.util.spec_from_file_location("pilot_smoke", SMOKE)
    module = importlib.util.module_from_spec(spec)
    sys.path.insert(0, str(SMOKE.parent))
    spec.loader.exec_module(module)
    return module


def run_ids_and_addresses():
    problems = []
    m = smoke_module()
    if m is None:
        check("5.0e", "smoke_run_ids_and_addresses_match_the_cleanup_pattern", [f"{SMOKE.relative_to(ROOT)} does not exist"])
        return
    for _ in range(20):
        run = m.run_id()
        a, b = m.addresses(run)
        if not m.RUN.fullmatch(run) or not (a.startswith(f"smoke-{run}-a@") and b.startswith(f"smoke-{run}-b@")):
            problems.append(f"run {run} gives {a} and {b}")
        if not all(m.ADDRESS.fullmatch(x) for x in (a, b)):
            problems.append(f"{a} or {b} is outside the cleanup's pattern")
    for bad in ("20261123T000000Z-0123abcd", "20261123t000000z-0123abc", "x", "20261123t000000z-0123abcd-a"):
        try:
            m.addresses(bad)
            problems.append(f"addresses() accepted the run id {bad!r}")
        except ValueError:
            pass
    script = (AWS / "pilot-kratos-admin.sh").read_text() if (AWS / "pilot-kratos-admin.sh").is_file() else ""
    if f"smoke_address='{m.ADDRESS.pattern}'" not in script or f"smoke_run='{m.RUN.pattern}'" not in script:
        problems.append("the host scripts' patterns are not the smoke's")
    check("5.0e", "smoke_run_ids_and_addresses_match_the_cleanup_pattern", problems)


MAIL = b"""Return-Path: <bounce@mail.pilot.fbatchex.com>
Received-SPF: pass (spfCheck: domain of mail.pilot.fbatchex.com designates 192.0.2.5 as permitted sender)
Authentication-Results: amazonses.com;
 spf=pass (spfCheck: domain of mail.pilot.fbatchex.com designates 192.0.2.5 as permitted sender) smtp.mailfrom=mail.pilot.fbatchex.com;
 dkim=pass header.i=@pilot.fbatchex.com;
 dmarc=pass header.from=pilot.fbatchex.com;
From: FBX <no-reply@pilot.fbatchex.com>
To: smoke-20261123t000000z-0123abcd-a@pilot.fbatchex.com
Subject: Your FBX verification code
Message-ID: <0100abc@email.amazonses.com>
MIME-Version: 1.0
Content-Type: multipart/alternative; boundary="b"

--b
Content-Type: text/plain; charset=UTF-8

Your verification code is 482913. It expires in 45 minutes.
--b
Content-Type: text/html; charset=UTF-8

<p>Your verification code is <b>482913</b>.</p>
--b--
"""
SS = """LISTEN 0 4096 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=1,fd=3))
LISTEN 0 4096 127.0.0.1:8080 0.0.0.0:* users:(("fbx-exchange",pid=2,fd=9))
LISTEN 0 4096 [::]:443 [::]:* users:(("caddy",pid=3,fd=7))
LISTEN 0 4096 [::1]:4434 [::]:* users:(("kratos",pid=4,fd=7))
LISTEN 0 4096 0.0.0.0:80 0.0.0.0:* users:(("caddy",pid=3,fd=6))
"""
GROUPS = {"SecurityGroups": [{"IpPermissions": [
    {"IpProtocol": "tcp", "FromPort": 80, "ToPort": 80, "IpRanges": [{"CidrIp": "0.0.0.0/0"}], "Ipv6Ranges": [], "UserIdGroupPairs": [], "PrefixListIds": []},
    {"IpProtocol": "tcp", "FromPort": 443, "ToPort": 443, "IpRanges": [{"CidrIp": "0.0.0.0/0"}], "Ipv6Ranges": [], "UserIdGroupPairs": [], "PrefixListIds": []},
    {"IpProtocol": "tcp", "FromPort": 22, "ToPort": 22, "IpRanges": [{"CidrIp": "203.0.113.7/32"}], "Ipv6Ranges": [], "UserIdGroupPairs": [], "PrefixListIds": []},
]}]}


def parsing():
    problems = []
    m = smoke_module()
    if m is None:
        check("5.0f", "smoke_reads_codes_verdicts_and_live_listings", [f"{SMOKE.relative_to(ROOT)} does not exist"])
        return
    if m.code_from_mail(MAIL) != "482913":
        problems.append(f"the code read is {m.code_from_mail(MAIL)!r}")
    if not m.message_to(MAIL, "smoke-20261123t000000z-0123abcd-a@pilot.fbatchex.com") or m.message_to(MAIL, "smoke-20261123t000000z-0123abcd-b@pilot.fbatchex.com"):
        problems.append("the mail's recipient is misread")
    if m.verdicts(MAIL) != {"spf": "PASS", "dkim": "PASS", "dmarc": "PASS"}:
        problems.append(f"the verdicts read are {m.verdicts(MAIL)}")
    failed = MAIL.replace(b"dkim=pass", b"dkim=fail")
    if m.verdicts(failed).get("dkim") != "FAIL":
        problems.append("a failed DKIM verdict is not read as FAIL")
    if m.verdicts(b"From: a@b\r\n\r\nx") != {}:
        problems.append("a mail with no Authentication-Results gives verdicts")
    note = {"receipt": {"spfVerdict": {"status": "PASS"}, "dkimVerdict": {"status": "FAIL"}, "dmarcVerdict": {"status": "PASS"}}}
    if m.verdicts_from_notification(note) != {"spf": "PASS", "dkim": "FAIL", "dmarc": "PASS"}:
        problems.append("the SNS notification's verdicts are misread")
    if m.listening_outside_loopback(SS) != {22, 80, 443}:
        problems.append(f"ss gives {m.listening_outside_loopback(SS)}")
    if m.listening_outside_loopback(SS + "LISTEN 0 4096 172.17.0.1:4434 0.0.0.0:*\n") != {22, 80, 443, 4434}:
        problems.append("a bridge address listener is not counted outside loopback")
    if m.docker_ports_outside_loopback("127.0.0.1:8025->8025/tcp\n0.0.0.0:4434->4434/tcp, [::]:4434->4434/tcp\n\n") != {4434}:
        problems.append("docker's published ports are misread")
    if m.rule_problems(GROUPS):
        problems.append(f"the plan's three rules give {m.rule_problems(GROUPS)}")
    extra = json.loads(json.dumps(GROUPS))
    extra["SecurityGroups"][0]["IpPermissions"].append({"IpProtocol": "tcp", "FromPort": 8443, "ToPort": 8443, "IpRanges": [{"CidrIp": "203.0.113.7/32"}]})
    if "unexpected rule tcp 8443" not in m.rule_problems(extra):
        problems.append(f"an 8443 rule gives {m.rule_problems(extra)}")
    wide = json.loads(json.dumps(GROUPS))
    wide["SecurityGroups"][0]["IpPermissions"][2]["IpRanges"] = [{"CidrIp": "0.0.0.0/0"}]
    if not any("tcp 22" in p for p in m.rule_problems(wide)):
        problems.append("ssh open to the world is not flagged")
    check("5.0f", "smoke_reads_codes_verdicts_and_live_listings", problems)


def host_rig(tmp):
    bin_ = tmp / "bin"
    bin_.mkdir()
    (bin_ / "docker").write_text(FAKE_DOCKER)
    (bin_ / "docker").chmod(0o755)
    invites = tmp / "invites"
    invites.mkdir()
    env = {**os.environ, "PATH": f"{bin_}:{os.environ['PATH']}", "FAKE_LOG": str(tmp / "log"), "FBX_INVITES_DIR": str(invites)}
    return env, invites


def host(env, script, *args):
    return subprocess.run(["bash", str(AWS / script), *args], env=env, capture_output=True, text=True, timeout=120, check=False)


def scripts_refuse():
    problems = []
    missing = [s for s in HOST_SCRIPTS if not (AWS / s).is_file()]
    if missing:
        check("5.0g", "smoke_scripts_refuse_any_other_address_before_any_call", [f"{missing} do not exist"])
        return
    run = "20261123t000000z-0123abcd"
    with tempfile.TemporaryDirectory() as tmp:
        env, invites = host_rig(Path(tmp))
        (invites / "invites").write_text("alice@example.test\n")
        cases = [("pilot-smoke-cleanup.sh", [a]) for a in ("alice@example.test", "smoke@pilot.fbatchex.com", f"xsmoke-{run}-a@pilot.fbatchex.com",
                                                            f"smoke-{run}-a@other.example", f"smoke-{run}-c@pilot.fbatchex.com",
                                                            f"smoke-{run}-a@pilot.fbatchex.com.evil", "20261123T000000Z-0123abcd", "*")]
        cases += [("pilot-smoke-cleanup.sh", ["--sweep", run]), ("pilot-smoke-cleanup.sh", ["--count", "alice@example.test"]), ("pilot-smoke-cleanup.sh", []),
                  ("pilot-smoke-invite.sh", ["add", "alice@example.test"]), ("pilot-smoke-invite.sh", ["add", f"{run}-a"]),
                  ("pilot-smoke-invite.sh", ["remove", run]), ("pilot-reset-identity.sh", ["totp", "a b@example.test"]),
                  ("pilot-reset-identity.sh", ["totp", "x;id@example.test"]), ("pilot-reset-identity.sh", ["drop", "alice@example.test"])]
        for script, args in cases:
            (Path(tmp) / "log").write_text("")
            r = host(env, script, *args)
            if r.returncode != 1:
                problems.append(f"{script} {args} exited {r.returncode}, not 1")
            if (Path(tmp) / "log").read_text():
                problems.append(f"{script} {args} called docker before refusing")
        if (invites / "invites").read_text() != "alice@example.test\n":
            problems.append("a refused call changed the invite list")
        r = host({**env, "FBX_PROJECT": "other"}, "pilot-smoke-cleanup.sh", run)
        if r.returncode != 1 or (Path(tmp) / "log").read_text():
            problems.append("a project name other than fbx or fbx-test-<run id> was accepted")
    check("5.0g", "smoke_scripts_refuse_any_other_address_before_any_call", problems)


def cleanup_allow_list():
    problems = []
    if any(not (AWS / s).is_file() for s in HOST_SCRIPTS):
        check("5.0h", "smoke_invite_and_cleanup_touch_only_smoke_lines", ["the host scripts do not exist"])
        return
    x, y, z = "20261123t000000z-0123abcd", "20261123t010000z-89abcdef", "20261124t000000z-00000000"
    keep = ["alice@example.test", "bob@example.test", f"xsmoke-{x}-a@pilot.fbatchex.com", "smoke@pilot.fbatchex.com", f"smoke-{x}-a@other.example"]
    with tempfile.TemporaryDirectory() as tmp:
        env, invites = host_rig(Path(tmp))
        live = invites / "invites"
        live.write_text("\n".join(keep + [f"smoke-{x}-a@pilot.fbatchex.com", f"smoke-{x}-b@pilot.fbatchex.com",
                                          f"smoke-{y}-a@pilot.fbatchex.com", f"smoke-{y}-b@pilot.fbatchex.com"]) + "\n")
        live.chmod(0o640)
        r = host(env, "pilot-smoke-cleanup.sh", x)
        lines = live.read_text().splitlines()
        if r.returncode != 0 or any(l.startswith(f"smoke-{x}-") and l.endswith("@pilot.fbatchex.com") for l in lines) or not set(keep) <= set(lines) \
                or f"smoke-{y}-a@pilot.fbatchex.com" not in lines:
            problems.append(f"cleanup of run {x} gave exit {r.returncode} and the list {lines}: {r.stderr[-200:]}")
        if stat.S_IMODE(live.stat().st_mode) != 0o640:
            problems.append("cleanup changed the invite list's mode")
        r = host(env, "pilot-smoke-cleanup.sh", "--count", y)
        if r.returncode != 0 or not r.stdout.startswith("0 identities and 2 invites"):
            problems.append(f"--count {y} printed {r.stdout!r}")
        r = host(env, "pilot-smoke-invite.sh", "add", z)
        r2 = host(env, "pilot-smoke-invite.sh", "add", z)
        lines = live.read_text().splitlines()
        if r.returncode or r2.returncode or lines.count(f"smoke-{z}-a@pilot.fbatchex.com") != 1 or lines.count(f"smoke-{z}-b@pilot.fbatchex.com") != 1 \
                or not set(keep) <= set(lines):
            problems.append(f"two adds of run {z} gave {lines}")
        r = host(env, "pilot-smoke-cleanup.sh", "--sweep")
        lines = live.read_text().splitlines()
        if r.returncode != 0 or sorted(lines) != sorted(keep):
            problems.append(f"--sweep left {lines}, not only the testers and look-alikes: {r.stderr[-200:]}")
        if not (Path(tmp) / "log").read_text().count("socat"):
            problems.append("the cleanup never asked Kratos's admin API for identities")
    check("5.0h", "smoke_invite_and_cleanup_touch_only_smoke_lines", problems)


def play_ships_scripts():
    play = yaml.safe_load((AWS / "ansible" / "pilot.yml").read_text())
    tasks = [t for t in play[0]["tasks"] if t.get("name") == "The smoke and reset scripts"]
    problems = []
    if len(tasks) != 1:
        problems.append("pilot.yml has no task named \"The smoke and reset scripts\"")
    else:
        items = {item["dest"]: item for item in tasks[0].get("loop") or []}
        for name in [*HOST_SCRIPTS, "pilot-invites-replace.sh", "fbx_request.py"]:
            if name not in items:
                problems.append(f"the play does not copy {name} to /opt/fbx/deploy")
        if tasks[0]["ansible.builtin.copy"].get("dest") != "/opt/fbx/deploy/{{ item.dest }}":
            problems.append("the scripts do not go to /opt/fbx/deploy")
    check("5.0i", "play_ships_the_smoke_and_reset_scripts_to_the_host", problems)


ACCOUNT = "0123456789abcdef0123456789abcdef"
OTHER_ACCOUNT = "fedcba9876543210fedcba9876543210"
CSRF = "csrf-selftest"
TESTNET4 = "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx"
MAINNET = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
SITE = ROOT / "deploy" / "front" / "site"
GENERATION = "3d3c734b3f46c707dd2fe9226d1e3cfc"
TERMS = {"limits": {"BTC": {"ceiling": "2100000000000000", "day": "50000", "exchange_day": "50000", "net": "50000"},
                    "ETH": {"ceiling": "1000000000000000000000000000", "day": None, "exchange_day": None, "net": None},
                    "TRX": {"ceiling": "1000000000000000000", "day": None, "exchange_day": None, "net": None},
                    "USDT": {"ceiling": "1000000000000000000", "day": "50000000", "exchange_day": "50000000", "net": "50000000"}},
         "markets": {"BTC-USDT": {"max_lots": 10000, "max_open": 200, "max_price": 10000000000, "max_value": "1000000000000", "min_price": 1}},
         "operators": ["a" * 64, "b" * 64],
         "rails": [{"minimum": "10000", "rail": "BTC/bitcoin-testnet4", "token": None}]}
TESTNET4_RAIL = {"account_day_limit": "0.0005", "asset": "BTC", "exchange_day_limit": "0.0005", "minimum": "0.0001", "network": "bitcoin-testnet4"}
REGTEST_RAIL = {**TESTNET4_RAIL, "network": "bitcoin-regtest"}
SEPOLIA_RAIL = {"account_day_limit": "50", "asset": "USDT", "exchange_day_limit": "50", "minimum": "1", "network": "ethereum-sepolia"}


def pilot_csp():
    found = re.findall(r'Content-Security-Policy "([^"]+)"', (AWS / "Caddyfile.pilot.j2").read_text())
    if len(found) != 1:
        fail(f"deploy/aws/Caddyfile.pilot.j2 sets {len(found)} CSPs, not one")
    return found[0]


class StubHost:
    def __init__(self, **scenario):
        self.rails = scenario.get("rails", [TESTNET4_RAIL])
        self.addresses = scenario.get("addresses", [{"state": "pending"}, {"state": "pending"}, {"state": "ready", "address": TESTNET4}])
        self.address_account = scenario.get("address_account", ACCOUNT)
        self.available = scenario.get("available", "0")
        self.accept_mainnet = scenario.get("accept_mainnet", False)
        self.accept_unfunded = scenario.get("accept_unfunded", False)
        self.history_account = scenario.get("history_account", ACCOUNT)
        self.qr_extra = scenario.get("qr_extra", b"")
        self.qr_csp = scenario.get("qr_csp")
        self.page_csp = scenario.get("page_csp")
        self.address_reads, self.posts, self.deletes, self.made = 0, [], [], []
        self.origin = None


class Stub(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, status, body=None, raw=None, headers=None):
        data = raw if raw is not None else json.dumps(body).encode()
        self.send_response(status)
        for name, value in (headers or {"Content-Type": "application/json"}).items():
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def refuse(self, status, code):
        self.send(status, {"code": code, "message": code, "generation": GENERATION, "watermark": {"gen": GENERATION, "seq": 67}})

    def page(self, name, extra, csp):
        self.send(200, raw=(SITE / name).read_bytes() + extra,
                  headers={"Content-Type": "text/javascript" if name.endswith(".js") else "text/html",
                           "Content-Security-Policy": csp or pilot_csp(), "X-Content-Type-Options": "nosniff"})

    def do_GET(self):
        h = self.server.host
        path, _, query = self.path.partition("?")
        if path == "/":
            return self.page("index.html", b"", h.page_csp)
        if path == "/vendor/qrcode.js":
            return self.page("vendor/qrcode.js", h.qr_extra, h.qr_csp or h.page_csp)
        if path == "/v1/session":
            return self.send(200, {"account": ACCOUNT, "csrf": CSRF, "generation": GENERATION})
        if path == "/v1/rails":
            return self.send(200, {"generation": GENERATION, "rails": h.rails, "watermark": {"gen": GENERATION, "seq": 13}})
        if path == "/v1/deposit-address":
            if urllib.parse.parse_qs(query) != {"asset": ["BTC"], "network": ["bitcoin-testnet4"]}:
                return self.refuse(400, "rail")
            answer = h.addresses[min(h.address_reads, len(h.addresses) - 1)]
            h.address_reads += 1
            return self.send(200, {**answer, "account": h.address_account, "generation": GENERATION})
        if path == "/v1/balance":
            return self.send(200, {"btc_available": h.available, "btc_held": "0", "usdt_available": "0"})
        if path == "/v1/withdrawals":
            return self.send(200, {"withdrawals": h.made, "next": None, "account": h.history_account})
        self.refuse(404, "not_found")

    def written(self):
        h = self.server.host
        raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if self.headers.get("Origin") != h.origin or self.headers.get("X-CSRF-Token") != CSRF:
            self.refuse(403, "csrf")
            return h, None
        return h, json.loads(raw) if raw else {}

    def do_POST(self):
        h, body = self.written()
        if body is None:
            return
        if self.path != "/v1/withdrawals":
            return self.refuse(404, "not_found")
        h.posts.append(body)
        if "expect_account" in body and body["expect_account"] != ACCOUNT:
            return self.refuse(409, "account")
        if (body.get("asset"), body.get("network")) != ("BTC", "bitcoin-testnet4"):
            return self.refuse(400, "rail")
        mainnet = not str(body.get("to", "")).startswith("tb1")
        if mainnet and not h.accept_mainnet:
            return self.refuse(400, "address")
        sats = int(decimal.Decimal(str(body.get("amount", "0"))) * 100_000_000)
        if sats > int(h.available) and not h.accept_unfunded and not mainnet:
            return self.refuse(409, "insufficient")
        h.made.append({"id": len(h.made) + 1, "client_id": body.get("client_id"), "asset": "BTC", "network": "bitcoin-testnet4",
                       "to": body.get("to"), "amount": body.get("amount"), "fee": "0", "state": "requested", "attempts": []})
        self.send(201, {"id": len(h.made)})

    def do_DELETE(self):
        h, body = self.written()
        if body is None:
            return
        h.deletes.append((self.path, body))
        for item in h.made:
            if self.path == f"/v1/withdrawals/{item['id']}" and body.get("expect_account") == ACCOUNT:
                item["state"] = "cancelled"
                return self.send(200, {"id": item["id"], "state": "cancelled"})
        self.refuse(404, "withdrawal")


@contextlib.contextmanager
def stub(**scenario):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Stub)
    server.host = StubHost(**scenario)
    server.host.origin = f"http://127.0.0.1:{server.server_address[1]}"
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield server.host.origin, server.host
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=30)


def funds_module(number, name, function):
    m = smoke_module()
    if m is None:
        check(number, name, [f"{SMOKE.relative_to(ROOT)} does not exist"])
        return None
    if not callable(getattr(m, function, None)):
        check(number, name, [f"{SMOKE.relative_to(ROOT)} has no {function}"])
        return None
    m.ADDRESS_WAIT_S, m.ADDRESS_POLL_S = 4, 0.5
    return m


def session(m, origin):
    return m.k.Client(origin + "/auth")


def rails_check():
    number, name = "5.0j", "smoke_rails_check_passes_the_pilot_rail_and_fails_another_rail_or_other_limits"
    m = funds_module(number, name, "rails_problems")
    if m is None:
        return
    problems = []
    with stub() as (origin, _):
        got = m.rails_problems(session(m, origin), origin, TERMS)
        if got:
            problems.append(f"the recorded pilot answer gives {got}")
    for case, scenario in (("the three rails of S31", {"rails": [REGTEST_RAIL, TESTNET4_RAIL, SEPOLIA_RAIL]}),
                           ("a USDT rail beside testnet4", {"rails": [TESTNET4_RAIL, SEPOLIA_RAIL]}),
                           ("no rail", {"rails": []}),
                           ("an account day limit of 0.0004", {"rails": [{**TESTNET4_RAIL, "account_day_limit": "0.0004"}]}),
                           ("no exchange day limit", {"rails": [{**TESTNET4_RAIL, "exchange_day_limit": None}]}),
                           ("a minimum of 0.0002", {"rails": [{**TESTNET4_RAIL, "minimum": "0.0002"}]})):
        with stub(**scenario) as (origin, _):
            if not m.rails_problems(session(m, origin), origin, TERMS):
                problems.append(f"{case} passed")
    with stub() as (origin, _):
        changed = json.loads(json.dumps(TERMS))
        changed["limits"]["BTC"]["day"] = "40000"
        if not m.rails_problems(session(m, origin), origin, changed):
            problems.append("an answer of 0.0005 passed against terms of 40,000 satoshis a day")
    check(number, name, problems)


def address_check():
    number, name = "5.0k", "smoke_address_check_waits_for_ready_and_fails_a_never_ready_other_account_or_mainnet_address"
    m = funds_module(number, name, "address_problems")
    if m is None:
        return
    problems = []
    with stub() as (origin, host):
        got = m.address_problems(session(m, origin), origin)
        if got or host.address_reads != 3:
            problems.append(f"pending twice then ready gives {got} after {host.address_reads} reads, not none after 3")
    for case, scenario in (("an address that stays pending", {"addresses": [{"state": "pending"}]}),
                           ("another account's address", {"address_account": OTHER_ACCOUNT}),
                           ("an answer with no account", {"address_account": None}),
                           ("a mainnet address", {"addresses": [{"state": "ready", "address": MAINNET}]}),
                           ("a mistyped testnet4 address", {"addresses": [{"state": "ready", "address": TESTNET4[:-1] + "y"}]})):
        with stub(**scenario) as (origin, _):
            if not m.address_problems(session(m, origin), origin):
                problems.append(f"{case} passed")
    check(number, name, problems)


def withdrawal_check():
    number, name = "5.0l", "smoke_withdrawal_check_sends_expect_account_and_fails_an_accepted_mainnet_address_or_unfunded_amount"
    m = funds_module(number, name, "withdrawal_problems")
    if m is None:
        return
    problems = []
    for available in ("0", "12345"):
        with stub(available=available) as (origin, host):
            got = m.withdrawal_problems(session(m, origin), origin, TERMS)
            if got:
                problems.append(f"the refusing exchange with {available} sat available gives {got}")
            if len(host.posts) != 2 or any(p.get("expect_account") != ACCOUNT for p in host.posts):
                problems.append(f"the POSTs were {host.posts}, not two each naming the session's account")
            elif host.posts[0].get("to") != MAINNET or host.posts[0].get("amount") != "0.0001":
                problems.append(f"the first POST was {host.posts[0]}, not the minimum to a mainnet address")
            elif decimal.Decimal(host.posts[1]["amount"]) * 100_000_000 != int(available) + 10000 or not host.posts[1]["to"].startswith("tb1"):
                problems.append(f"the second POST was {host.posts[1]}, not available plus the minimum to a testnet4 address")
            elif len({p.get("client_id") for p in host.posts}) != 2:
                problems.append("the two POSTs share a client_id")
    for case, scenario in (("an accepted mainnet address", {"accept_mainnet": True}),
                           ("an accepted unfunded amount", {"accept_unfunded": True})):
        with stub(**scenario) as (origin, host):
            if not m.withdrawal_problems(session(m, origin), origin, TERMS):
                problems.append(f"{case} passed")
            if [p for p, b in host.deletes if b.get("expect_account") == ACCOUNT] != [f"/v1/withdrawals/{i['id']}" for i in host.made]:
                problems.append(f"after {case} the smoke did not cancel it with expect_account: {host.deletes}")
    with stub(history_account=OTHER_ACCOUNT) as (origin, _):
        if not m.withdrawal_problems(session(m, origin), origin, TERMS):
            problems.append("a withdrawals answer of another account passed")
    check(number, name, problems)


def qr_check():
    number, name = "5.0m", "smoke_qr_check_passes_the_pinned_file_and_fails_another_hash_or_csp"
    m = funds_module(number, name, "qr_problems")
    if m is None:
        return
    problems = []
    with stub() as (origin, _):
        got = m.qr_problems(origin)
        if got:
            problems.append(f"the repository's site gives {got}")
    other = pilot_csp().replace("default-src 'self'", "default-src 'self' 'unsafe-inline'")
    for case, scenario in (("a QR file with one more byte", {"qr_extra": b"\n"}),
                           ("a QR file under another CSP", {"qr_csp": other}),
                           ("a page and QR file both under another CSP", {"page_csp": other})):
        with stub(**scenario) as (origin, _):
            if not m.qr_problems(origin):
                problems.append(f"{case} passed")
    check(number, name, problems)


CHECKS = [derivation_steps, derivation_file, key_script, run_ids_and_addresses, parsing, scripts_refuse, cleanup_allow_list,
          play_ships_scripts, rails_check, address_check, withdrawal_check, qr_check]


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
