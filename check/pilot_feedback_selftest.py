import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "deploy" / "aws" / "pilot-feedback.sh"
WATCH = ROOT / "deploy" / "aws" / "pilot-feedback-watch.sh"
IDENTITY = "0e0db065-4e6d-4b0a-a26e-2d9d9eac20ca"
DOCKER = """#!/bin/sh
case "$1" in
  ps) echo abc123 ;;
  exec) cat "$FAKE_ROWS" ;;
  run) cat > /dev/null; printf 'HTTP/1.0 200 OK\\r\\n\\r\\n'; cat "$FAKE_IDENTITY" ;;
  *) echo "unexpected docker $*" >&2; exit 1 ;;
esac
"""


def fail(message):
    sys.exit(f"FAIL: {message}")


def run(rows, identity, *args):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "bin").mkdir()
        docker = tmp / "bin" / "docker"
        docker.write_text(DOCKER)
        docker.chmod(0o755)
        (tmp / "rows").write_text("".join(json.dumps(r) + "\n" for r in rows))
        (tmp / "identity").write_text(json.dumps(identity))
        env = {"PATH": f"{tmp / 'bin'}:{os.environ['PATH']}", "FAKE_ROWS": str(tmp / "rows"), "FAKE_IDENTITY": str(tmp / "identity")}
        return subprocess.run(["bash", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=120, check=False)


def watch(tmp, unread, sns=0):
    bin_, deploy, logs = tmp / "bin", tmp / "deploy", tmp / "logs"
    for d in (bin_, deploy, logs, tmp / "config"):
        d.mkdir(exist_ok=True)
    (bin_ / "aws").write_text(f'#!/bin/sh\nprintf "%s\\n" "$AWS_PROFILE" "$@" >> "{tmp}/aws"\nexit {sns}\n')
    (bin_ / "aws").chmod(0o755)
    (deploy / "pilot-rollout.sh").write_text(f'[ "$2" = unread ] || exit 9\n{unread}\n')
    if WATCH.is_file():
        (deploy / WATCH.name).write_text(WATCH.read_text())
    env = {"PATH": f"{bin_}:{os.environ['PATH']}", "HOME": str(tmp), "FBX_PILOT_CONFIG": str(tmp / "config"), "FBX_DEPLOY_LOGS": str(logs)}
    r = subprocess.run(["bash", str(deploy / WATCH.name)], env=env, capture_output=True, text=True, timeout=60, check=False)
    read = lambda f: f.read_text() if f.exists() else ""
    sent = read(tmp / "aws")
    (tmp / "aws").unlink(missing_ok=True)
    return r.returncode, r.stdout + r.stderr, sent, read(logs / "feedback-unread.log")


def unread_watch():
    now = int(time.time())
    old, young = now - 90000, now - 80000
    since = lambda at: time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(at))
    three, skips = "echo UNREAD 3", "p1 sign-up: 429 signup_paused\n{0} p2 sign-up: 429 signup_paused\n{0} p2 sign-up: 429 signup_paused\n".format(young)
    for what, unread, kept, sns, rc, kept_line, mail in (
            ("a first unread row", three, {}, 0, 0, "unread 3 since ", None),
            ("rows unread for under a day", three, {"feedback-waiting": f"{young} 2"}, 0, 0, f"unread 3 since {since(young)}", None),
            ("rows unread for over a day", three, {"feedback-waiting": f"{old} 2"}, 0, 0, f"unread 3 since {since(old)}", ["3 messages", since(old), "pilot-feedback.sh"]),
            ("a mail sent under a day ago", three, {"feedback-waiting": f"{old} 3", "feedback-mailed": f"{young}"}, 0, 0, "unread 3 since ", None),
            ("a mail sent over a day ago", three, {"feedback-waiting": f"{old} 3", "feedback-mailed": f"{old}"}, 0, 0, "unread 3 since ", ["3 messages"]),
            ("a count that fell, so somebody read them", three, {"feedback-waiting": f"{old} 4"}, 0, 0, "unread 3 since ", None),
            ("nothing unread", "echo UNREAD 0", {"feedback-waiting": f"{old} 4"}, 0, 0, "unread 0", None),
            ("no count", "exit 1", {"feedback-waiting": f"{old} 3"}, 0, 0, "unread unknown", None),
            ("an answer that is no count", "echo UNREAD many", {}, 0, 0, "unread unknown", None),
            ("a smoke not whole for over a day", "echo UNREAD 0", {"skips": f"{old} {skips}"}, 0, 0, "smoke not whole", ["2 rollouts", since(old), "sign-up: 429 signup_paused"]),
            ("a smoke not whole for under a day", "echo UNREAD 0", {"skips": f"{young} {skips}"}, 0, 0, "smoke not whole", None),
            ("a topic that refuses", three, {"feedback-waiting": f"{old} 3"}, 1, 1, "mail not sent", ["3 messages"])):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            for d in ("logs", "config"):
                (tmp / d).mkdir()
            for name, body in kept.items():
                (tmp / "config" / "pilot-smoke-not-exercised" if name == "skips" else tmp / "logs" / name).write_text(body + "\n" * (not body.endswith("\n")))
            got, said, sent, private = watch(tmp, unread, sns)
            if got != rc or kept_line not in private or bool(sent) != bool(mail) or any(w not in sent for w in mail or ()) or re.search(r"\d", said):
                fail(f"{what}: the watch should end {rc}, keep {kept_line!r} in the private record, mail {mail} and put no number in the public log: {got} {private!r} {sent!r} {said!r}")
            if mail and not sent.startswith("fbx-pilot\nsns\npublish\n"):
                fail(f"the mail should go out as the pilot's profile: {sent!r}")
            _, _, again, _ = watch(tmp, unread)
            if bool(again) != (sns == 1):
                fail(f"{what}: a second run should mail only what the first could not: {again!r}")


def visitor_watch():
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        deploy = tmp / "deploy"
        deploy.mkdir()
        dimensions = ("page", "client", "distinct", "referrer", "utm_source", "ref", "events", "funnel", "stops", "coverage")
        line = json.dumps({**{key: {} for key in dimensions}, "page": {"/": 42}})
        prefix = shlex.quote(line[:-1] + ', "day": "')
        suffix = shlex.quote('"}')
        (deploy / "pilot-ops.sh").write_text(
            '[ "$1" = visitor-day ] || exit 9\n'
            f'printf "%s%s%s\\n" {prefix} "$2" {suffix}\n'
        )
        source = WATCH.with_name("pilot-visitors.py")
        if source.exists():
            (deploy / source.name).write_text(source.read_text())
        for _ in range(2):
            rc, said, sent, _ = watch(tmp, "echo UNREAD 0")
            if rc != 0 or sent or "42" in said:
                fail("the daily visitor watch exposed a count or changed the feedback result")
        private = tmp / "logs" / "visitors-daily.jsonl"
        if not private.exists() or [json.loads(row)["page"] for row in private.read_text().splitlines()] != [{"/": 42}]:
            fail("the deploy runner did not retain one private daily visitor count")
    print("PASS: the scheduled feedback watch records yesterday's visitor count privately and once")


def main():
    row = {"id": 7, "received_at": "2026-12-07T01:02:03Z", "identity": IDENTITY, "account": "0" * 32, "view": "account",
           "agent": "Browser/1.0", "may_reply": True, "message": "first\nsecond"}
    evil = "tester\u001b]0;owned\u0007@example.test\r\u009b2J"
    r = run([row], {"traits": {"email": evil}})
    if r.returncode != 0:
        fail(f"pilot-feedback.sh exited {r.returncode}: {r.stderr[-300:]}")
    bad = sorted({hex(ord(c)) for c in r.stdout if (ord(c) < 32 and c != "\n") or 127 <= ord(c) < 160})
    if bad:
        fail(f"the operator's terminal would get control characters from the Kratos email: {bad}")
    if "tester" not in r.stdout or "@example.test" not in r.stdout or "  | second" not in r.stdout:
        fail(f"the feedback or the reply address is not printed: {r.stdout!r}")
    for who, words, wanted in ((None, "no account address: an answer goes to an address in the message, if it gives one", False), (IDENTITY, "no reply wanted", True)):
        r = run([{**row, "identity": who, "account": None, "may_reply": False}], {})
        if r.returncode != 0 or words not in r.stdout or ("no reply wanted" in r.stdout) is not wanted:
            fail(f"a row that may not be answered at an account should say {words!r}: {r.stdout!r} {r.stderr[-200:]}")
    r = run([row], {}, "all", "extra")
    if r.returncode == 0 or "usage" not in r.stderr:
        fail("pilot-feedback.sh took two arguments")
    r = run([], {})
    if r.returncode != 0 or "no new feedback" not in r.stdout:
        fail(f"an empty read did not say so: {r.stdout!r} {r.stderr[-200:]}")
    print("PASS: pilot-feedback.sh prints no control character a Kratos email carries, prints the message and the reply address, refuses extra arguments and says when nothing is new, and says of a signed-out row that an answer needs an address in its message")
    unread_watch()
    print("PASS: pilot-feedback-watch.sh keeps the count of unread feedback in the private record on every run, says when it has none, and mails the private topic at most once a day, only for what has waited over a day")
    visitor_watch()


main()
