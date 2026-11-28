import base64
import contextlib
import decimal
import hashlib
import http.server
import importlib.util
import io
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
import time
import types
import urllib.parse
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
DERIVE = AWS / "ses-smtp-password.py"
KEY_SCRIPT = AWS / "ses-smtp-key.sh"
KEY_ID = "AKIA" + "Q" * 16
DOMAIN = "pilot.fbatchex.com"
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


ACCOUNT_ID = "688090942172"
EXCHANGE_SG = "sg-0907e29bfc5fb2cbf"
CUSTODY_SG = "sg-0c48dd668704662ca"
VPC = "vpc-01f81693281918aa1"
PRIVATE_IP = "172.31.33.120"
INSTANCE = {"groups": [EXCHANGE_SG], "vpc": VPC, "ip": PRIVATE_IP}
CUSTODY_ANSWER = {"SecurityGroups": [{"GroupId": CUSTODY_SG, "GroupName": "fbx-pilot-cert-custody", "OwnerId": ACCOUNT_ID, "VpcId": VPC,
                                      "IpPermissions": []}]}
NO_CUSTODY = {"SecurityGroups": []}
CUSTODY_INSTANCE = "i-01e43b2b3b7ba3af8"
ROGUE_INSTANCE = "i-0cccccccccccccccc"
CUSTODY_PROFILE = f"arn:aws:iam::{ACCOUNT_ID}:instance-profile/fbx-pilot-cert-custody"


def custody_eni(instance=CUSTODY_INSTANCE, eni_id="eni-0f87bc46f1d408ecd", **over):
    eni = {"NetworkInterfaceId": eni_id, "InterfaceType": "interface", "RequesterManaged": False, "Status": "in-use", "OwnerId": ACCOUNT_ID,
           "VpcId": VPC, "Groups": [{"GroupId": CUSTODY_SG, "GroupName": "fbx-pilot-cert-custody"}],
           "Attachment": {"InstanceId": instance, "InstanceOwnerId": ACCOUNT_ID, "Status": "attached", "DeviceIndex": 0}}
    eni.update(over)
    return eni


def custody_host(instance=CUSTODY_INSTANCE, name="fbx-pilot-cert-custody", profile=CUSTODY_PROFILE, vpc=VPC, state="running"):
    return {"InstanceId": instance, "State": {"Name": state}, "VpcId": vpc, "Tags": [{"Key": "Name", "Value": name}],
            "IamInstanceProfile": {"Arn": profile}, "SecurityGroups": [{"GroupId": CUSTODY_SG, "GroupName": "fbx-pilot-cert-custody"}]}


def carriers(interfaces=None, hosts=None, state=CUSTODY_INSTANCE):
    return {"interfaces": {"NetworkInterfaces": [custody_eni()] if interfaces is None else interfaces},
            "instances": {"Reservations": [{"Instances": [custody_host()] if hosts is None else hosts}]},
            "state": {"cert_custody_instance_id": {"sensitive": False, "type": "string", "value": state}} if state else {}}


CARRIED = carriers()


def custody_rule(port=9443, pairs=None, ranges=(), protocol="tcp"):
    pairs = [{"Description": "the certification custody service to the custody listener of the exchange", "UserId": ACCOUNT_ID,
              "GroupId": CUSTODY_SG}] if pairs is None else pairs
    rule = {"IpProtocol": protocol, "UserIdGroupPairs": pairs, "IpRanges": [{"CidrIp": r} for r in ranges], "Ipv6Ranges": [], "PrefixListIds": []}
    if protocol != "-1":
        rule.update(FromPort=port, ToPort=port)
    return rule


def with_rules(*rules):
    groups = json.loads(json.dumps(GROUPS))
    groups["SecurityGroups"][0].update(GroupId=EXCHANGE_SG, VpcId=VPC, OwnerId=ACCOUNT_ID)
    groups["SecurityGroups"][0]["IpPermissions"].extend(rules)
    return groups


PLANNED = with_rules(custody_rule())
CUSTODY_SS = f"LISTEN 0 4096 {PRIVATE_IP}:9443 0.0.0.0:* users:((\"docker-proxy\",pid=5,fd=7))\n"
CUSTODY_PS = f"127.0.0.1:9444->9444/tcp, {PRIVATE_IP}:9443->9443/tcp\n127.0.0.1:8025->8025/tcp\n"
LLMNR_SS = ("LISTEN 0 4096 0.0.0.0:5355 0.0.0.0:* users:((\"systemd-resolve\",pid=6,fd=12))\n"
            "LISTEN 0 4096 [::]:5355 [::]:* users:((\"systemd-resolve\",pid=6,fd=14))\n")


def bounds_check():
    number, name = "5.0p", "bounds_accept_exactly_the_planned_custody_rule_and_listener_and_refuse_5355"
    m = funds_module(number, name, "bounds_problems")
    if m is None:
        return
    problems = []
    passing = (
        ("the plan's three rules, no custody stack", INSTANCE, with_rules(), NO_CUSTODY, SS, "127.0.0.1:8025->8025/tcp\n"),
        ("the planned custody rule before W6", INSTANCE, PLANNED, CUSTODY_ANSWER, SS, "127.0.0.1:8025->8025/tcp\n"),
        ("the planned custody rule and the private 9443 listener after W6", INSTANCE, PLANNED, CUSTODY_ANSWER, SS + CUSTODY_SS, CUSTODY_PS),
    )
    for case, instance, groups, custody, ss, ps in passing:
        got = called(m.bounds_problems, instance, groups, custody, None if custody is NO_CUSTODY else CARRIED, ss, ps)
        if got:
            problems.append(f"{case} gives {got}, not a pass")
    other = dict(CUSTODY_ANSWER["SecurityGroups"][0], GroupId="sg-0aaaaaaaaaaaaaaaa", GroupName="fbx-pilot-other")
    failing = (
        ("a group rule with no custody stack", INSTANCE, PLANNED, NO_CUSTODY, SS, "", "unexpected rule"),
        ("a second group on 9443", INSTANCE, with_rules(custody_rule(pairs=[{"UserId": ACCOUNT_ID, "GroupId": CUSTODY_SG},
                                                                        {"UserId": ACCOUNT_ID, "GroupId": "sg-0aaaaaaaaaaaaaaaa"}])),
         CUSTODY_ANSWER, SS, "", "unexpected rule"),
        ("another group on 9443", INSTANCE, with_rules(custody_rule(pairs=[{"UserId": ACCOUNT_ID, "GroupId": "sg-0aaaaaaaaaaaaaaaa"}])),
         CUSTODY_ANSWER, SS, "", "unexpected rule"),
        ("the custody group on 9444", INSTANCE, with_rules(custody_rule(port=9444)), CUSTODY_ANSWER, SS, "", "unexpected rule"),
        ("the custody group on tcp 22", INSTANCE, with_rules(custody_rule(port=22)), CUSTODY_ANSWER, SS, "", "unexpected rule"),
        ("the custody group on every protocol", INSTANCE, with_rules(custody_rule(protocol="-1")), CUSTODY_ANSWER, SS, "", "unexpected rule"),
        ("the custody group on a port range", INSTANCE, with_rules(dict(custody_rule(), ToPort=9444)), CUSTODY_ANSWER, SS, "", "unexpected rule"),
        ("the custody group of another account", INSTANCE, with_rules(custody_rule(pairs=[{"UserId": "111122223333", "GroupId": CUSTODY_SG}])),
         CUSTODY_ANSWER, SS, "", "unexpected rule"),
        ("9443 from the custody group and a CIDR", INSTANCE, with_rules(custody_rule(ranges=["203.0.113.7/32"])), CUSTODY_ANSWER, SS, "",
         "unexpected rule"),
        ("9443 from a CIDR alone", INSTANCE, with_rules(custody_rule(pairs=[], ranges=["203.0.113.7/32"])), CUSTODY_ANSWER, SS, "",
         "unexpected rule tcp 9443"),
        ("two groups named fbx-pilot-cert-custody", INSTANCE, PLANNED, {"SecurityGroups": CUSTODY_ANSWER["SecurityGroups"] + [other]}, SS, "",
         "fbx-pilot-cert-custody"),
        ("a custody group in another VPC", INSTANCE, PLANNED,
         {"SecurityGroups": [dict(CUSTODY_ANSWER["SecurityGroups"][0], VpcId="vpc-0bbbbbbbbbbbbbbbb")]}, SS, "", "fbx-pilot-cert-custody"),
        ("a custody group of another owner", INSTANCE, PLANNED,
         {"SecurityGroups": [dict(CUSTODY_ANSWER["SecurityGroups"][0], OwnerId="111122223333")]}, SS, "", "fbx-pilot-cert-custody"),
        ("LLMNR on 5355", INSTANCE, PLANNED, CUSTODY_ANSWER, SS + LLMNR_SS, "", "the host listens on 5355 outside loopback"),
        ("9443 on every address", INSTANCE, PLANNED, CUSTODY_ANSWER, SS + "LISTEN 0 4096 0.0.0.0:9443 0.0.0.0:*\n", "", "the host listens on 9443"),
        ("9443 published on every address", INSTANCE, PLANNED, CUSTODY_ANSWER, SS, "0.0.0.0:9443->9443/tcp\n", "the host listens on 9443"),
        ("the private 9443 listener with no custody rule", INSTANCE, with_rules(), CUSTODY_ANSWER, SS + CUSTODY_SS, CUSTODY_PS, "the host listens on 9443"),
        ("the private 9443 listener with no custody stack", INSTANCE, with_rules(), NO_CUSTODY, SS + CUSTODY_SS, CUSTODY_PS, "the host listens on 9443"),
        ("the private 9443 listener beside a wider custody rule", INSTANCE, with_rules(custody_rule(ranges=["0.0.0.0/0"])), CUSTODY_ANSWER,
         SS + CUSTODY_SS, CUSTODY_PS, "the host listens on 9443"),
    )
    for case, instance, groups, custody, ss, ps, said in failing:
        got = called(m.bounds_problems, instance, groups, custody, None if custody is NO_CUSTODY else CARRIED, ss, ps)
        if not got or not any(said in p for p in got):
            problems.append(f"{case} gives {got}, not a fail naming {said!r}")
    check(number, name, problems)


def carriers_check():
    number, name = "5.0q", "bounds_accept_the_custody_rule_only_while_one_interface_on_the_custody_instance_carries_its_group"
    m = funds_module(number, name, "bounds_problems")
    if m is None:
        return
    problems = []
    after_w6 = (SS + CUSTODY_SS, CUSTODY_PS)
    passing = (
        ("one interface on the custody instance the custody state names", PLANNED, CARRIED),
        ("a custody group with no rule and no interface", with_rules(), carriers(interfaces=[], hosts=[])),
    )
    for case, groups, carried in passing:
        ss, ps = after_w6 if groups is PLANNED else (SS, "")
        got = called(m.bounds_problems, INSTANCE, groups, CUSTODY_ANSWER, carried, ss, ps)
        if got:
            problems.append(f"{case} gives {got}, not a pass")
    rogue = custody_host(ROGUE_INSTANCE, name="fbx-pilot-other", profile=f"arn:aws:iam::{ACCOUNT_ID}:instance-profile/fbx-pilot-other")
    failing = (
        ("the rule with no interface carrying the group", carriers(interfaces=[], hosts=[]), "0 interfaces carry fbx-pilot-cert-custody"),
        ("a second interface on another instance", carriers(interfaces=[custody_eni(), custody_eni(ROGUE_INSTANCE, "eni-0aaaaaaaaaaaaaaaa")],
                                                            hosts=[custody_host(), rogue]), "2 interfaces carry fbx-pilot-cert-custody"),
        ("a second interface on another instance, named", carriers(interfaces=[custody_eni(), custody_eni(ROGUE_INSTANCE, "eni-0aaaaaaaaaaaaaaaa")],
                                                                   hosts=[custody_host(), rogue]), ROGUE_INSTANCE),
        ("the one interface on another instance", carriers(interfaces=[custody_eni(ROGUE_INSTANCE)], hosts=[rogue]), ROGUE_INSTANCE),
        ("the one interface on another instance that copies the custody name and profile",
         carriers(interfaces=[custody_eni(ROGUE_INSTANCE)], hosts=[custody_host(ROGUE_INSTANCE)]), ROGUE_INSTANCE),
        ("the custody state naming the instance that carries the group, which has another Name tag",
         carriers(hosts=[custody_host(name="fbx-pilot-other")]), "is not the custody instance"),
        ("the custody state naming the instance that carries the group, which has another profile",
         carriers(hosts=[custody_host(profile=f"arn:aws:iam::{ACCOUNT_ID}:instance-profile/fbx-pilot-other")]), "is not the custody instance"),
        ("the custody instance in another VPC", carriers(hosts=[custody_host(vpc="vpc-0bbbbbbbbbbbbbbbb")]), "is not the custody instance"),
        ("the custody instance terminated", carriers(hosts=[custody_host(state="terminated")]), "is not the custody instance"),
        ("the carrying instance missing from describe-instances", carriers(hosts=[]), "is not the custody instance"),
        ("an unattached interface", carriers(interfaces=[custody_eni(Status="available", Attachment=None)]), "eni-0f87bc46f1d408ecd"),
        ("a requester-managed interface", carriers(interfaces=[custody_eni(RequesterManaged=True, InterfaceType="vpc_endpoint")]), "eni-0f87bc46f1d408ecd"),
        ("an interface of another account's instance", carriers(interfaces=[custody_eni(Attachment={"InstanceId": CUSTODY_INSTANCE,
                                                                                                   "InstanceOwnerId": "111122223333",
                                                                                                   "Status": "attached"})]), "eni-0f87bc46f1d408ecd"),
        ("a custody state with no instance output", carriers(state=None), "cert_custody_instance_id"),
        ("the custody group's carriers never read", None, "were not read"),
    )
    for case, carried, said in failing:
        got = called(m.bounds_problems, INSTANCE, PLANNED, CUSTODY_ANSWER, carried, *after_w6)
        if not got or not any(said in p for p in got):
            problems.append(f"{case} gives {got}, not a fail naming {said!r}")
    check(number, name, problems)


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
TERMS_FILE = "/opt/fbx/state/secrets/launch-terms.json"
STATES = ("requested", "sending", "in_flight", "completed", "cancelled", "failed")


def pilot_csp():
    found = re.findall(r'Content-Security-Policy "([^"]+)"', (AWS / "Caddyfile.pilot.j2").read_text())
    if len(found) != 1:
        fail(f"deploy/aws/Caddyfile.pilot.j2 sets {len(found)} CSPs, not one")
    return found[0]


class StubHost:
    def __init__(self, **scenario):
        self.rails = scenario.get("rails", [TESTNET4_RAIL])
        self.addresses = scenario.get("addresses", [{"state": "pending"}, {"state": "pending"}, {"state": "ready", "address": TESTNET4}])
        self.address_delays = scenario.get("address_delays", {})
        self.address_account = scenario.get("address_account", ACCOUNT)
        self.available = scenario.get("available", "0")
        self.held = scenario.get("held", "0")
        self.accept_mainnet = scenario.get("accept_mainnet", False)
        self.accept_unfunded = scenario.get("accept_unfunded", False)
        self.drop_after_take = scenario.get("drop_after_take", False)
        self.newer_after_take = scenario.get("newer_after_take", 0)
        self.cancel_fails = scenario.get("cancel_fails", False)
        self.history_account = scenario.get("history_account", ACCOUNT)
        self.history_body = scenario.get("history_body")
        self.history_drops = scenario.get("history_drops", False)
        self.address_drip = scenario.get("address_drip", 0)
        self.qr_extra = scenario.get("qr_extra", b"")
        self.qr_csp = scenario.get("qr_csp")
        self.page_csp = scenario.get("page_csp")
        self.address_reads, self.posts, self.deletes, self.made, self.history_reads = 0, [], [], [], []
        self.origin = None

    def funds(self, account):
        return {"btc_available": self.available, "btc_held": self.held, "usdt_available": "0"}

    def withdrawal(self, body, state):
        item = {"id": max([w["id"] for w in self.made], default=0) + 1, "client_id": body.get("client_id"), "asset": "BTC",
                "network": "bitcoin-testnet4", "to": body.get("to"), "amount": body.get("amount"), "fee": "0", "state": state, "attempts": []}
        self.made.append(item)
        return item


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

    def account(self):
        return ACCOUNT

    def refuse(self, status, code):
        self.send(status, {"code": code, "message": code, "generation": GENERATION, "watermark": {"gen": GENERATION, "seq": 67}})

    def page(self, name, extra, csp):
        self.send(200, raw=(SITE / name).read_bytes() + extra,
                  headers={"Content-Type": "text/javascript" if name.endswith(".js") else "text/html",
                           "Content-Security-Policy": csp or pilot_csp(), "X-Content-Type-Options": "nosniff"})

    def history(self, query):
        h = self.server.host
        h.history_reads.append(query)
        if h.history_drops:
            self.close_connection = True
            return
        if h.history_body is not None:
            return self.send(200, h.history_body)
        q = urllib.parse.parse_qs(query)
        limit = int(q.get("limit", ["50"])[0])
        before = int(q["before"][0]) if "before" in q else None
        items = sorted((w for w in h.made if before is None or w["id"] < before), key=lambda w: -w["id"])
        page = items[:limit]
        self.send(200, {"withdrawals": page, "next": page[-1]["id"] if len(items) > limit else None, "account": h.history_account})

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
            delay = h.address_delays.get(h.address_reads, 0)
            h.address_reads += 1
            if delay:
                threading.Event().wait(delay)
            if h.address_drip:
                data = json.dumps({**answer, "account": h.address_account, "generation": GENERATION}).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                for n in range(len(data)):
                    self.wfile.write(data[n:n + 1])
                    self.wfile.flush()
                    threading.Event().wait(h.address_drip / len(data))
                return
            return self.send(200, {**answer, "account": h.address_account, "generation": GENERATION})
        if path == "/v1/balance":
            return self.send(200, h.funds(self.account()))
        if path == "/v1/withdrawals":
            return self.history(query)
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
        if sats > int(h.funds(self.account())["btc_available"]) and not h.accept_unfunded and not mainnet:
            return self.refuse(409, "insufficient")
        item = h.withdrawal(body, "requested")
        for n in range(h.newer_after_take):
            h.withdrawal({"client_id": 10 ** 15 + n, "to": TESTNET4, "amount": "0.0001"}, "completed")
        if h.drop_after_take:
            self.close_connection = True
            return
        self.send(201, {"id": item["id"]})

    def do_DELETE(self):
        h, body = self.written()
        if body is None:
            return
        h.deletes.append((self.path, body))
        if h.cancel_fails:
            return self.refuse(503, "resuming")
        for item in h.made:
            if self.path == f"/v1/withdrawals/{item['id']}" and body.get("expect_account") == ACCOUNT:
                item["state"] = "cancelled"
                return self.send(200, {"id": item["id"], "state": "cancelled"})
        self.refuse(404, "withdrawal")


class StubServer(http.server.ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        if not isinstance(sys.exc_info()[1], (BrokenPipeError, ConnectionResetError)):
            super().handle_error(request, client_address)


@contextlib.contextmanager
def stub(handler=Stub, host=None, **scenario):
    server = StubServer(("127.0.0.1", 0), handler)
    server.host = host or StubHost(**scenario)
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


def called(function, *args):
    try:
        return function(*args)
    except TypeError as e:
        return [f"{function.__name__} does not take {len(args)} arguments: {e}"]


def rails_check():
    number, name = "5.0j", "smoke_rails_check_passes_the_pinned_pilot_rail_and_fails_another_rail_other_limits_or_another_terms_file"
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
    both = json.loads(json.dumps(TERMS))
    both["limits"]["BTC"]["day"] = "40000"
    with stub(rails=[{**TESTNET4_RAIL, "account_day_limit": "0.0004"}]) as (origin, _):
        if not m.rails_problems(session(m, origin), origin, both):
            problems.append("a terms file and a route that agree on 40,000 satoshis a day passed against the pinned 50,000")
    for case, change in (("a second rail", lambda t: t["rails"].append({"minimum": "10000", "rail": "BTC/bitcoin-regtest", "token": None})),
                         ("a net limit of 60,000 satoshis", lambda t: t["limits"]["BTC"].update(net="60000")),
                         ("no limits", lambda t: t.pop("limits"))):
        terms = json.loads(json.dumps(TERMS))
        change(terms)
        with stub() as (origin, _):
            got = m.rails_problems(session(m, origin), origin, terms)
            if not any("terms file" in p for p in got):
                problems.append(f"a terms file with {case} gave {got}, no line on the terms file")
    check(number, name, problems)


def address_check():
    number, name = "5.0k", "smoke_address_check_waits_for_ready_within_one_deadline_and_fails_a_late_never_ready_other_account_or_mainnet_address"
    m = funds_module(number, name, "address_problems")
    if m is None:
        return
    problems = []
    with stub() as (origin, host):
        got = m.address_problems(session(m, origin), origin)
        if got or host.address_reads != 3:
            problems.append(f"pending twice then ready gives {got} after {host.address_reads} reads, not none after 3")
    for case, scenario in (("an address that stays pending", {"addresses": [{"state": "pending"}]}),
                           ("a ready answer that comes after the deadline",
                            {"addresses": [{"state": "pending"}, {"state": "ready", "address": TESTNET4}], "address_delays": {1: 5}}),
                           ("a ready answer whose bytes drip past the deadline",
                            {"addresses": [{"state": "ready", "address": TESTNET4}], "address_drip": 9}),
                           ("another account's address", {"address_account": OTHER_ACCOUNT}),
                           ("an answer with no account", {"address_account": None}),
                           ("a mainnet address", {"addresses": [{"state": "ready", "address": MAINNET}]}),
                           ("a mistyped testnet4 address", {"addresses": [{"state": "ready", "address": TESTNET4[:-1] + "y"}]})):
        with stub(**scenario) as (origin, _):
            began = time.monotonic()
            got = m.address_problems(session(m, origin), origin)
            spent = time.monotonic() - began
            if not got:
                problems.append(f"{case} passed")
            elif spent > m.ADDRESS_WAIT_S + 1:
                problems.append(f"{case} took {spent:.1f} s against a {m.ADDRESS_WAIT_S} s deadline")
    check(number, name, problems)


def withdrawal_check():
    number, name = ("5.0l", "smoke_withdrawal_check_runs_only_unfunded_sends_expect_account_and_reconciles_every_client_id_with_the_whole_history")
    m = funds_module(number, name, "withdrawal_problems")
    if m is None:
        return
    problems = []
    with stub() as (origin, host):
        got = called(m.withdrawal_problems, session(m, origin), origin)
        if got:
            problems.append(f"the refusing exchange gives {got}")
        if len(host.posts) != 2 or any(p.get("expect_account") != ACCOUNT or p.get("amount") != "0.0001" for p in host.posts):
            problems.append(f"the POSTs were {host.posts}, not two of the minimum each naming the session's account")
        elif host.posts[0].get("to") != MAINNET or not host.posts[1].get("to", "").startswith("tb1"):
            problems.append(f"the POSTs went to {[p.get('to') for p in host.posts]}, not a mainnet then a testnet4 address")
        elif len({p.get("client_id") for p in host.posts}) != 2:
            problems.append("the two POSTs share a client_id")
        if not host.history_reads:
            problems.append("the history was never read")
    for case, scenario in (("12,345 satoshis available", {"available": "12345"}), ("0.0001 BTC held", {"held": "0.0001"})):
        with stub(**scenario) as (origin, host):
            got = called(m.withdrawal_problems, session(m, origin), origin)
            if not got or host.posts:
                problems.append(f"with {case} the check gave {got} after {len(host.posts)} POSTs, not a failure before any")
    for case, scenario in (("an accepted mainnet address", {"accept_mainnet": True}),
                           ("an accepted unfunded amount", {"accept_unfunded": True}),
                           ("a mainnet address taken with its answer lost, listed on the second page",
                            {"accept_mainnet": True, "drop_after_take": True, "newer_after_take": 120})):
        with stub(**scenario) as (origin, host):
            got = called(m.withdrawal_problems, session(m, origin), origin)
            taken = [w for w in host.made if w["client_id"] in {p.get("client_id") for p in host.posts}]
            if not got:
                problems.append(f"{case} passed")
            if not taken or any(w["state"] != "cancelled" for w in taken):
                problems.append(f"after {case} the taken withdrawals are {taken}, not all cancelled")
            if sorted(p for p, b in host.deletes if b.get("expect_account") == ACCOUNT) != sorted(f"/v1/withdrawals/{w['id']}" for w in taken):
                problems.append(f"after {case} the cancels were {host.deletes}")
    with stub(accept_mainnet=True, cancel_fails=True) as (origin, host):
        got = called(m.withdrawal_problems, session(m, origin), origin)
        if not any("unresolved" in p and str(host.made[0]["id"]) in p for p in got):
            problems.append(f"a cancel that fails gives {got}, not the withdrawal unresolved by id")
    with stub(accept_mainnet=True, history_drops=True) as (origin, host):
        try:
            got = called(m.withdrawal_problems, session(m, origin), origin)
        except Exception as e:
            got = []
            problems.append(f"a history read with no answer raised {type(e).__name__} out of the check")
        sent = [p.get("client_id") for p in host.posts]
        if not any("unresolved" in p and all(str(c) in p for c in sent) for p in got):
            problems.append(f"a history read with no answer gives {got}, not the client_ids {sent} unresolved")
    for case, body in (("no withdrawals field", {"next": None, "account": ACCOUNT}),
                       ("a null withdrawals field", {"withdrawals": None, "next": None, "account": ACCOUNT}),
                       ("a record that is not an object", {"withdrawals": ["x"], "next": None, "account": ACCOUNT}),
                       ("a record with no client_id", {"withdrawals": [{"id": 3, "state": "cancelled"}], "next": None, "account": ACCOUNT}),
                       ("no next field", {"withdrawals": [], "account": ACCOUNT}),
                       ("another account", {"withdrawals": [], "next": None, "account": OTHER_ACCOUNT})):
        with stub(history_body=body) as (origin, _):
            if not called(m.withdrawal_problems, session(m, origin), origin):
                problems.append(f"a history with {case} passed")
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


SECRET = "JBSWY3DPEHPK3PXP"
BTC_FAUCET_SATS, USDT_FAUCET_MICROS, LOT_SATS = 10_000_000, 10_000_000_000, 10_000
SMOKE_NUMBERS = ["5.1", "5.2", "5.3", "5.4", "5.5", "5.6", "5.7", "5.9", "5.10", "5.11", "5.12", "5.13", "5.14", "5.15", "5.16", "5.17"]


class SmokeHost(StubHost):
    def __init__(self, **scenario):
        super().__init__(**scenario)
        self.invited, self.identities, self.sessions, self.flows, self.codes, self.orders = set(), {}, {}, {}, {}, []
        self.balances = {}
        self.terms_missing = scenario.get("terms_missing", False)
        self.ssh_down_at = scenario.get("ssh_down_at")
        self.listen_5355 = scenario.get("listen_5355", False)
        self.extra_rules = scenario.get("extra_rules", [])
        self.carriers = scenario.get("carriers", CARRIED)
        self.down = False
        self.lock = threading.Lock()

    def funds(self, account):
        return dict(self.balances.setdefault(account, super().funds(account)))

    def credit(self, account, asset, units):
        held = self.balances.setdefault(account, super().funds(account))
        held[f"{asset}_available"] = str(int(held[f"{asset}_available"]) + units)

    def fill(self):
        sell, buy = (next(o for o in self.orders if o["side"] == side) for side in ("sell", "buy"))
        for order, sign in ((sell, -1), (buy, 1)):
            self.credit(order["account"], "btc", sign * LOT_SATS)
            self.credit(order["account"], "usdt", -sign * sell["price"] * LOT_SATS // 100)

    def flow(self, kind, email=None, fid=None):
        fid = fid or secrets.token_hex(16)
        self.flows[fid] = email
        nodes = [{"attributes": {"name": "csrf_token", "value": "kratos-csrf"}}]
        if kind == "settings":
            nodes.append({"attributes": {"id": "totp_secret_key", "text": {"text": SECRET}}})
        return {"id": fid, "ui": {"nodes": nodes}}

    def new_session(self, email):
        token = secrets.token_hex(16)
        self.sessions[token] = {"email": email, "aal": "aal1", "revoked": False, "at": time.time()}
        return token


class SmokeStub(Stub):
    def account(self):
        s = self.session()
        return None if s is None else self.server.host.identities[s["email"]]["account"]

    def session(self):
        h = self.server.host
        cookie = re.search(r"ory_kratos_session=([0-9a-f]+)", self.headers.get("Cookie") or "")
        s = h.sessions.get(cookie.group(1)) if cookie else None
        return None if s is None or s["revoked"] else s

    def body(self):
        raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        return json.loads(raw) if raw else {}

    def signed(self, status, body, token):
        self.send(status, body, headers={"Content-Type": "application/json", "Set-Cookie": f"ory_kratos_session={token}; Path=/; HttpOnly"})

    def whoami(self, s):
        h = self.server.host
        if s is None:
            return self.refuse(401, "session")
        if s["aal"] == "aal1" and h.identities[s["email"]]["totp"]:
            return self.send(403, {"error": {"id": "session_aal2_required"}, "flow": h.flow("login")["id"]})
        stamp = lambda t: time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(t))
        self.send(200, {"authenticator_assurance_level": s["aal"], "authenticated_at": stamp(s["at"]), "expires_at": stamp(s["at"] + 86400)})

    def do_GET(self):
        h = self.server.host
        path, _, query = self.path.partition("?")
        with h.lock:
            hit = re.fullmatch(r"/auth/self-service/(registration|login|verification|settings)/browser", path)
            if hit:
                return self.send(200, h.flow(hit.group(1)))
            if path == "/auth/self-service/login/flows":
                return self.send(200, h.flow("login", fid=urllib.parse.parse_qs(query)["id"][0]))
            if path == "/auth/sessions/whoami":
                return self.whoami(self.session())
            if path == "/v1/session":
                s = self.session()
                if s is None or s["aal"] != "aal2":
                    return self.refuse(401, "session")
                return self.send(200, {"account": h.identities[s["email"]]["account"], "csrf": CSRF, "opened": {"gen": GENERATION, "seq": 1}})
            if path == "/v1/history":
                return self.send(200, {"entries": [{"kind": "fill"}] if len(h.orders) >= 2 else []})
        return super().do_GET()

    def kratos(self, kind, fid, body):
        h = self.server.host
        if kind == "registration":
            email = body["traits"]["email"]
            if email not in h.invited:
                return self.send(403, {"code": "invite"})
            h.identities[email] = {"password": body["password"], "totp": False,
                                   "account": ACCOUNT if email.endswith(f"-a@{DOMAIN}") else OTHER_ACCOUNT}
            return self.signed(200, {"identity": {"traits": {"email": email}}}, h.new_session(email))
        if kind == "verification":
            if "code" in body:
                good = h.flows.get(fid) is not None and body["code"] == h.codes.get(h.flows[fid])
                return self.send(200, {"state": "passed_challenge"}) if good else self.refuse(400, "code")
            return self.send(200, h.flow("verification", email=body["email"]))
        if kind == "login" and body.get("method") == "password":
            known = h.identities.get(body.get("identifier"))
            if known is None or known["password"] != body.get("password"):
                return self.refuse(400, "credentials")
            return self.signed(200, {"session": {}}, h.new_session(body["identifier"]))
        s = self.session()
        if s is None:
            return self.refuse(401, "session")
        if kind == "login":
            s["aal"] = "aal2"
        else:
            h.identities[s["email"]]["totp"] = True
        self.send(200, {"state": "success"})

    def do_POST(self):
        h = self.server.host
        path, _, query = self.path.partition("?")
        hit = re.fullmatch(r"/auth/self-service/(registration|login|verification|settings)", path)
        with h.lock:
            if hit:
                return self.kratos(hit.group(1), urllib.parse.parse_qs(query).get("flow", [None])[0], self.body())
            if path in ("/v1/faucet", "/v1/orders"):
                if self.session() is None:
                    self.body()
                    return self.refuse(401, "session")
                _, body = self.written()
                if body is None:
                    return
                if path == "/v1/orders":
                    h.orders.append({**body, "account": self.account()})
                    if len(h.orders) == 2:
                        h.fill()
                    return self.send(200, {"reply": "accepted"})
                h.credit(self.account(), "btc", BTC_FAUCET_SATS)
                h.credit(self.account(), "usdt", USDT_FAUCET_MICROS)
                return self.send(200, {})
        return super().do_POST()

    def do_DELETE(self):
        if self.path == "/v1/orders":
            _, body = self.written()
            return None if body is None else self.send(200, {})
        return super().do_DELETE()


INSTANCE_ID_ASKED = "i-0123456789abcdef0"


class FakePilot:
    def __init__(self, m, origin, host):
        self.origin, self.auth, self.ip, self.mail_bucket, self.host, self.mails = origin, origin + "/auth", "192.0.2.1", "stub", host, 0
        self.m, self.config = m, Path("/nonexistent/fbx-config")

    def tf(self, *args):
        return "i-0123456789abcdef0\n"

    def cert_tf(self, *args):
        if args != ("output", "-json"):
            raise RuntimeError(f"tf.sh {' '.join(args)} is not on the stub")
        return json.dumps(self.host.carriers["state"])

    def aws(self, *args):
        if args[:2] == ("ec2", "describe-network-interfaces"):
            if f"Name=group-id,Values={CUSTODY_SG}" not in args:
                raise RuntimeError(f"aws {' '.join(args)} is not on the stub")
            return json.dumps(self.host.carriers["interfaces"])
        if args[:2] == ("ec2", "describe-instances") and "--instance-ids" in args and INSTANCE_ID_ASKED not in args:
            asked = {a for a in args if a.startswith("i-")}
            hosts = [h for r in self.host.carriers["instances"]["Reservations"] for h in r["Instances"] if h["InstanceId"] in asked]
            return json.dumps({"Reservations": [{"Instances": hosts}]})
        if args[:2] == ("ec2", "describe-instances"):
            query = args[args.index("--query") + 1] if "--query" in args else ""
            return json.dumps(INSTANCE["groups"] if query.endswith("SecurityGroups[].GroupId") else INSTANCE)
        if args[:2] == ("ec2", "describe-security-groups") and "--filters" in args:
            wanted = {"Name=group-name,Values=fbx-pilot-cert-custody", f"Name=vpc-id,Values={VPC}"}
            return json.dumps(CUSTODY_ANSWER if wanted <= set(args) else NO_CUSTODY)
        if args[:2] == ("ec2", "describe-security-groups") and EXCHANGE_SG in args:
            return json.dumps(with_rules(custody_rule(), *self.host.extra_rules))
        raise RuntimeError(f"aws {' '.join(args[:2])} is not on the stub")

    def ssh(self, command, check=True):
        rc, out, err = self.answer(command)
        saved = self.m.subprocess
        self.m.subprocess = types.SimpleNamespace(run=lambda argv, **kw: subprocess.CompletedProcess(argv, rc, out, err))
        try:
            return self.m.Pilot.ssh(self, command, check)
        finally:
            self.m.subprocess = saved

    def answer(self, command):
        h, words = self.host, command.split()
        h.down = h.down or (h.ssh_down_at is not None and h.ssh_down_at in command)
        if h.down:
            return 255, "", f"ssh: connect to host {self.ip} port 22: Connection timed out\r\n"
        if "launch-terms.json" in command and h.terms_missing:
            return 1, "", f"cat: {TERMS_FILE}: No such file or directory\n"
        if "pilot-smoke-invite.sh" in command:
            h.invited |= {f"smoke-{words[-1]}-{side}@{DOMAIN}" for side in "ab"}
            out = ""
        elif "pilot-reset-identity.sh revoke" in command:
            for s in h.sessions.values():
                s["revoked"] = s["revoked"] or s["email"] == words[-1]
            out = ""
        elif "ss -tlnH" in command:
            out = SS + CUSTODY_SS + (LLMNR_SS if h.listen_5355 else "")
        elif "docker ps" in command:
            out = CUSTODY_PS
        elif "/opt/fbx/host.env" in command:
            out = "".join(f"FBX_{n.upper()}_IMAGE=688090942172.dkr.ecr.us-east-1.amazonaws.com/fbx-{n}@sha256:{'0' * 64}\n"
                          for n in ("exchange", "minio", "chrony", "front"))
        elif "docker image rm" in command:
            out = ""
        elif "launch-terms.json" in command:
            out = json.dumps(TERMS)
        elif "pilot-smoke-cleanup.sh --count" in command:
            out = "0 identities and 0 invites\n"
        elif "pilot-smoke-cleanup.sh" in command:
            out = ""
        else:
            raise RuntimeError(f"the stub host has no answer for {words[:3]}")
        return 0, out, ""

    def code(self, address, since, seen=()):
        self.mails += 1
        code = f"{100000 + secrets.randbelow(900000)}"
        self.host.codes[address] = code
        return f"mail-{self.mails}", MAIL.replace(b"482913", code.encode()), code


def refused(address, timeout=None):
    raise ConnectionRefusedError(f"{address} refused")


def smoke_run_check():
    number, name = "5.0n", "smoke_run_prints_all_sixteen_checks_passes_a_good_stub_host_and_fails_one_bad_answer_for_each_funds_check_and_for_5_7"
    m = funds_module(number, name, "run_smoke")
    if m is None:
        return
    m.socket = types.SimpleNamespace(create_connection=refused)
    m.try_host.coinbase_ticks = lambda: 9_000_000
    m.k.step_after = lambda after: int(after) + 1
    problems = []
    for target, scenario in ((None, {}), ("5.14", {"rails": [REGTEST_RAIL, TESTNET4_RAIL, SEPOLIA_RAIL]}),
                             ("5.15", {"addresses": [{"state": "pending"}]}), ("5.16", {"accept_mainnet": True}),
                             ("5.17", {"qr_extra": b"\n"}), ("5.7", {"listen_5355": True}),
                             ("5.7", {"extra_rules": [custody_rule(port=9444)]}),
                             ("5.7", {"extra_rules": [custody_rule(pairs=[{"UserId": ACCOUNT_ID, "GroupId": "sg-0aaaaaaaaaaaaaaaa"}])]}),
                             ("5.7", {"carriers": carriers(interfaces=[], hosts=[])}),
                             ("5.7", {"carriers": carriers(interfaces=[custody_eni(), custody_eni(ROGUE_INSTANCE, "eni-0aaaaaaaaaaaaaaaa")],
                                                           hosts=[custody_host(), custody_host(ROGUE_INSTANCE)])}),
                             ("5.7", {"carriers": carriers(interfaces=[custody_eni(ROGUE_INSTANCE)], hosts=[custody_host(ROGUE_INSTANCE)])})):
        with stub(SmokeStub, SmokeHost(**scenario)) as (origin, host):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                exit_code = m.run_smoke(FakePilot(m, origin, host), "20261125t000000z-0123abcd", "certification", "24h", False)
        lines = [re.match(r"(PASS|FAIL) (5\.[0-9]+) ", l) for l in out.getvalue().splitlines()]
        seen = [(l.group(2), l.group(1)) for l in lines if l]
        failed = sorted({n for n, verdict in seen if verdict == "FAIL"}, key=SMOKE_NUMBERS.index)
        case = "the good stub host" if target is None else f"a bad answer for {target}"
        if sorted(n for n, _ in seen) != sorted(SMOKE_NUMBERS):
            problems.append(f"with {case} the run printed {[n for n, _ in seen]}, not each of the sixteen once")
        if failed != ([] if target is None else [target]) or exit_code != (0 if target is None else 1):
            problems.append(f"with {case} the run failed {failed} and exited {exit_code}: "
                            f"{[l for l in out.getvalue().splitlines() if l.startswith('FAIL')][:3]}")
    check(number, name, problems)


def smoke_run(m, scenario):
    with stub(SmokeStub, SmokeHost(**scenario)) as (origin, host):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            exit_code = m.run_smoke(FakePilot(m, origin, host), "20261125t000000z-0123abcd", "certification", "24h", False)
    lines = out.getvalue().splitlines()
    numbered = [(hit.group(2), hit.group(1), line) for line in lines for hit in [re.match(r"(PASS|FAIL) (5\.[0-9]+) ", line)] if hit]
    return exit_code, lines, numbered


def smoke_run_terms_check():
    number, name = "5.0o", "smoke_run_fails_5_14_alone_on_a_missing_terms_file_and_stops_the_run_only_when_ssh_cannot_reach_the_host"
    m = funds_module(number, name, "run_smoke")
    if m is None:
        return
    m.socket = types.SimpleNamespace(create_connection=refused)
    m.try_host.coinbase_ticks = lambda: 9_000_000
    m.k.step_after = lambda after: int(after) + 1
    problems = []
    exit_code, lines, numbered = smoke_run(m, {"terms_missing": True})
    failed = [n for n, verdict, _ in numbered if verdict == "FAIL"]
    stops = [l for l in lines if l.startswith("FAIL: ")]
    if sorted(n for n, _, _ in numbered) != sorted(SMOKE_NUMBERS):
        problems.append(f"with no terms file the run printed {[n for n, _, _ in numbered]}, not each of the sixteen once: {stops}")
    if failed != ["5.14"] or exit_code != 1:
        problems.append(f"with no terms file the run failed {failed} and exited {exit_code}, not 5.14 alone and 1")
    named = [l for n, verdict, l in numbered if n == "5.14" and verdict == "FAIL"]
    if not named or TERMS_FILE not in named[0] or "No such file or directory" not in named[0]:
        problems.append(f"with no terms file 5.14 printed {named}, not a FAIL naming {TERMS_FILE} and the cat error")
    if stops:
        problems.append(f"with no terms file the run printed the whole-run stop {stops}")
    exit_code, lines, numbered = smoke_run(m, {"ssh_down_at": "launch-terms.json"})
    stops = [l for l in lines if l.startswith("FAIL: ")]
    if numbered != [(n, "PASS", l) for n, _, l in numbered] or [n for n, _, _ in numbered] != SMOKE_NUMBERS[:4] or exit_code != 1:
        problems.append(f"with SSH gone at the terms read the run printed {[(n, v) for n, v, _ in numbered]} and exited {exit_code}, "
                        f"not 5.1 to 5.4 passed, nothing after and 1")
    if len(stops) != 1 or not stops[0].startswith("FAIL: ssh could not reach the host 192.0.2.1") or TERMS_FILE in stops[0]:
        problems.append(f"with SSH gone the run printed {stops}, not one stop line saying ssh could not reach the host")
    check(number, name, problems)


CHECKS = [derivation_steps, derivation_file, key_script, run_ids_and_addresses, parsing, scripts_refuse, cleanup_allow_list,
          play_ships_scripts, rails_check, address_check, withdrawal_check, qr_check, bounds_check, carriers_check, smoke_run_check,
          smoke_run_terms_check]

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
