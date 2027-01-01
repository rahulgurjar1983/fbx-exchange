import io
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ed25519_rfc8032
import fbx_request
import kratos_flows as k
import page_e2e
import pilot_identity_local as pil

ROOT = Path(__file__).resolve().parent.parent
AWS = ROOT / "deploy" / "aws"
SCRIPT = AWS / "pilot-ops.sh"
HOST = "203.0.113.10"
MID = 10_000_000
BOOK_MAX = 190
WANT = ["O.1", "O.2", "O.3", "O.4", "O.5", "O.6", "O.6a", "O.7"]
SSH = """#!/bin/sh
printf '%s\\n' "$*" >> "$FAKE_SSH_LOG"
while [ "$#" -gt 0 ] && [ "$1" != sudo ]; do shift; done
[ "$1 $2" = "sudo -n" ] || { echo "the command is not run through sudo -n" >&2; exit 97; }
shift 2
exec sh -c "$*"
"""
DOCKER = """#!/bin/sh
case "$*" in *"$FAKE_DOCKER_FAILS"*) echo "planted failure" >&2; exit 1 ;; esac
exec "$REAL_DOCKER" "$@"
"""


class Operator:
    def __init__(self, stack, tmp):
        self.stack, self.log = stack, tmp / "ssh.log"
        self.bin, self.broken, self.config, self.deploy = tmp / "bin", tmp / "broken", tmp / "config", tmp / "deploy"
        for d in (self.bin, self.broken, self.config, self.deploy):
            d.mkdir()
        self.tool(self.bin / "ssh", SSH)
        self.tool(self.broken / "docker", DOCKER)
        self.log.touch()
        shutil.copy(AWS / "pilot-kratos-admin.sh", self.deploy)
        shutil.copy(ROOT / "check" / "fbx_request.py", self.deploy)
        (self.config / "pilot-exchange-known_hosts").write_text(f"{HOST} ssh-ed25519 AAAA\n")
        self.said = []

    @staticmethod
    def tool(path, text):
        path.write_text(text)
        path.chmod(0o755)

    def run(self, *args, api=None, fails=None, config=None):
        path = f"{self.bin}:{os.environ['PATH']}"
        env = {**os.environ, "FAKE_SSH_LOG": str(self.log), "FBX_PILOT_CONFIG": str(config or self.config), "FBX_DEPLOY_DIR": str(self.deploy),
               "FBX_PROJECT": self.stack.project, "FBX_API_URL": api or self.stack.base}
        if fails:
            path = f"{self.broken}:{path}"
            env |= {"FAKE_DOCKER_FAILS": fails, "REAL_DOCKER": shutil.which("docker")}
        r = subprocess.run(["bash", str(SCRIPT), *args], env={**env, "PATH": path}, capture_output=True, text=True, timeout=300, check=False,
                           stdin=subprocess.DEVNULL)
        self.said.append(r.stdout + r.stderr)
        return r


def sql(stack, db, text):
    r = stack.compose("exec", "-T", "postgres", "psql", "-X", "-q", "-U", "postgres", "-d", db, "-tA", "-v", "ON_ERROR_STOP=1", "-c", text)
    if r.returncode != 0:
        k.fail(f"{db} did not answer {text!r}: {r.stderr[-300:]}")
    return r.stdout.strip()


def budget(name):
    m = re.search(rf"pub const {name}: \w+ = ([0-9_]+);", (ROOT / "crates" / "fbx-budget" / "src" / "lib.rs").read_text())
    if m is None:
        k.fail(f"fbx-budget has no {name}")
    return int(m.group(1).replace("_", ""))


def place(stack, user, client_id, side, price):
    status, answer = pil.v1(stack, user["client"], "POST", "/v1/orders", {"client_id": client_id, "side": side, "price": price, "lots": 1, "tif": "gtc"})
    if status != 200 or answer.get("reply") != "accepted":
        k.fail(f"a {side} at {price} answered {status}: {answer}")
    return answer["order"]


def fills(stack):
    return int(sql(stack, "journal", "SELECT count(*) FROM journal WHERE kind = 'fill'"))


def until(what, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if what():
            return True
        time.sleep(1)
    return False


def row(out, account):
    hit = [line.split() for line in out.splitlines() if line.startswith(account)]
    return hit[0] if len(hit) == 1 else None


def refusals(op, tmp):
    problems = []
    for args in ((), ("stop",), ("who", "x"), ("stop", "abc"), ("stop", "A" * 32), ("stop", "0" * 32 + ";id"), ("drop", "0" * 32), ("on-host", "who")):
        r = op.run(*args)
        if r.returncode == 0 or "usage" not in r.stderr:
            problems.append(f"{args} exited {r.returncode}: {r.stderr[-200:]}")
    empty = tmp / "empty"
    empty.mkdir()
    r = op.run("who", config=empty)
    if r.returncode == 0 or "pilot-exchange-known_hosts" not in r.stderr:
        problems.append(f"with no pinned host key it exited {r.returncode}: {r.stderr[-200:]}")
    if op.log.read_text():
        problems.append("a refused command reached the host")
    r = op.run("stop", "0" * 32)
    if r.returncode == 0 or "no account" not in r.stderr:
        problems.append(f"an unknown account exited {r.returncode}: {r.stderr[-200:]}")
    used = op.log.read_text()
    for need in (f"admin@{HOST}", "StrictHostKeyChecking=yes", "BatchMode=yes", f"UserKnownHostsFile={op.config}/pilot-exchange-known_hosts"):
        if need not in used:
            problems.append(f"ssh runs without {need}")
    pil.check("O.1", "a_bad_command_never_reaches_the_host_and_a_good_one_goes_to_the_pinned_host_as_root", problems)


def who(op, stack, mallory, bob):
    problems = []
    before = sql(stack, "identity", "SELECT count(*) FROM api_key"), sql(stack, "identity", "SELECT sum(n) FROM daily_count")
    r = op.run("who")
    after = sql(stack, "identity", "SELECT count(*) FROM api_key"), sql(stack, "identity", "SELECT sum(n) FROM daily_count")
    if r.returncode != 0:
        problems.append(f"who exited {r.returncode}: {r.stderr[-500:]}")
    if before != after:
        problems.append(f"who changed the identity database: {before} then {after}")
    day = dict(line.split("|") for line in sql(stack, "identity", "SELECT kind, n FROM daily_count WHERE day = (now() AT TIME ZONE 'UTC')::date").splitlines())
    for label, got, limit in (("open orders", 2, BOOK_MAX), ("sign-ups today", day.get("registrations"), budget("OPEN_REGISTRATIONS_PER_DAY")),
                              ("codes today", day.get("emails"), budget("OPEN_EMAILS_PER_DAY")), ("faucet claims today", day.get("faucet"), budget("FAUCET_CLAIMS_PER_DAY"))):
        if not re.search(rf"^{label}\s+{got} of {limit}\b", r.stdout, re.MULTILINE):
            problems.append(f"no line says {label} {got} of {limit}")
    want = {mallory["account"]: ["2", "1.1%", "4", "1", "1", "1", "open"], bob["account"]: ["0", "0.0%", "1", "1", "1", "0", "open"]}
    for account, cells in want.items():
        got = row(r.stdout, account)
        if got is None or got[1:] != cells:
            problems.append(f"the row is {got and got[1:]}, not {cells}")
    rows = [line.split()[0] for line in r.stdout.splitlines() if re.match(r"[0-9a-f]{32}\s", line)]
    if rows[:1] != [mallory["account"]]:
        problems.append("the account with the most open orders is not first")
    if problems:
        print(r.stdout, flush=True)
    pil.check("O.2", "who_lists_accounts_by_open_orders_with_the_days_use_against_its_limits_and_changes_nothing", problems)


def key_works(stack, key):
    return fbx_request.signed(stack.base, str(key), "GET", "/v1/orders/open")[0] == 200


def open_orders(stack, account, keys):
    return len(stack.observe(account, keys)[0] or [])


def live_keys(stack, account):
    return int(sql(stack, "identity", f"SELECT count(*) FROM api_key WHERE account = decode('{account}', 'hex') AND state <> 'revoked'"))


def stop(op, stack, mallory, bob, key, keys):
    problems = []
    account = mallory["account"]
    if not key_works(stack, key):
        problems.append("the account's key did not work before the stop, so nothing is proved")
    r = op.run("stop", account, fails="key revoke")
    if r.returncode == 0 or "run it again" not in r.stderr:
        problems.append(f"a stop whose key revoke failed exited {r.returncode}: {r.stderr[-300:]}")
    if mallory["client"].call("GET", "/sessions/whoami")[0] == 200:
        problems.append("the session outlived the first step of a failed stop")
    r = op.run("stop", account, api="http://127.0.0.1:9")
    if r.returncode == 0 or "run it again" not in r.stderr:
        problems.append(f"a stop that could not cancel the orders exited {r.returncode}: {r.stderr[-300:]}")
    if live_keys(stack, account) != 0:
        problems.append("a stop that failed at the orders left a live key, its own or the account's")
    left = open_orders(stack, account, keys)
    if left != 2:
        problems.append(f"{left} orders were open before the last step, not 2, so the cancel is not proved")
    r = op.run("stop", account)
    if r.returncode != 0:
        problems.append(f"stop exited {r.returncode}: {r.stderr[-500:]}")
    for said in ("sign-in locked", "sessions ended", "keys revoked", "2 open orders cancelled", f"stopped {account}"):
        if said not in r.stdout:
            problems.append(f"stop does not say {said!r}: {r.stdout[-400:]}")
    if live_keys(stack, account) != 0 or key_works(stack, key):
        problems.append("a key of the account still works")
    if open_orders(stack, account, keys) != 0:
        problems.append("the account still has open orders")
    if pil.v1(stack, mallory["client"], "GET", "/v1/session")[0] == 200:
        problems.append("the old session still answers")
    status = pil.password_login(stack, mallory["address"], mallory["password"])[1]
    if status in (200, 422):
        problems.append(f"the locked person signed in: {status}")
    r = op.run("stop", account)
    if r.returncode != 0 or "0 open orders" not in r.stdout:
        problems.append(f"a second stop exited {r.returncode}: {r.stdout[-300:]} {r.stderr[-300:]}")
    r = op.run("who")
    got = row(r.stdout, account)
    if got is None or got[1] != "0" or got[-1] != "LOCKED":
        problems.append(f"who shows the stopped account as {got and got[1:]}")
    if pil.v1(stack, bob["client"], "GET", "/v1/session")[0] != 200:
        problems.append("another person lost their session")
    pil.check("O.3", "stop_locks_the_person_out_revokes_every_key_and_cancels_every_order_after_a_failure_at_any_step", problems)


def start(op, stack, mallory, key):
    problems = []
    r = op.run("start", mallory["account"])
    if r.returncode != 0 or "sign-in open" not in r.stdout:
        problems.append(f"start exited {r.returncode}: {r.stdout[-200:]} {r.stderr[-300:]}")
    c, status, _ = pil.password_login(stack, mallory["address"], mallory["password"])
    status, answer, mallory["step"] = pil.second_factor(c, mallory["secret"], mallory["step"])
    if status != 200 or answer.get("authenticator_assurance_level") != "aal2":
        problems.append(f"the person did not sign in after start: {status}")
    status, session = pil.v1(stack, c, "GET", "/v1/session")
    if status != 200 or session.get("account") != mallory["account"]:
        problems.append(f"the session after start answered {status}, not the same account")
    if key_works(stack, key):
        problems.append("start brought a revoked key back")
    pil.check("O.4", "start_lets_the_person_in_again_with_the_same_password_and_second_factor_and_no_old_key", problems)


def sign_up(stack):
    c = k.Client(stack.auth)
    return k.submit(c, "registration", k.start(c, "registration"),
                    {"method": "password", "traits": {"email": f"new-{secrets.token_hex(4)}@example.test"}, "password": secrets.token_urlsafe(18)})


def count_on(stack, days):
    return sql(stack, "identity", f"SELECT n FROM daily_count WHERE kind = 'registrations' AND day = (now() AT TIME ZONE 'UTC')::date + {days}")


def pause(op, stack):
    problems = []
    limit = budget("OPEN_REGISTRATIONS_PER_DAY")
    before = count_on(stack, 0)
    started = sql(stack, "journal", "SELECT max(epoch) FROM journal")
    for n in (1, 2):
        r = op.run("pause-sign-up")
        if r.returncode != 0 or "until resume-sign-up" not in r.stdout:
            problems.append(f"pause {n} exited {r.returncode}: {r.stdout[-200:]} {r.stderr[-300:]}")
    status, answer = sign_up(stack)
    if status != 429 or answer.get("code") != "signup_paused":
        problems.append(f"a sign-up while paused answered {status}: {str(answer)[:200]}")
    for days in (0, 1, 30, 365):
        got = count_on(stack, days)
        if not got or int(got) < limit:
            problems.append(f"{days} days from now sign-up is open again")
    r = op.run("who")
    if not re.search(r"^sign-ups today\s+paused\b", r.stdout, re.MULTILINE):
        problems.append("who does not say sign-up is paused")
    r = op.run("resume-sign-up")
    if r.returncode != 0:
        problems.append(f"resume exited {r.returncode}: {r.stderr[-300:]}")
    if count_on(stack, 0) != before:
        problems.append(f"today's count is {count_on(stack, 0)} after the resume, not {before}")
    left = sql(stack, "identity", "SELECT count(*) FROM daily_count WHERE day > (now() AT TIME ZONE 'UTC')::date OR kind NOT IN ('registrations', 'emails', 'faucet', 'feedback')")
    if left != "0":
        problems.append(f"the resume left {left} rows")
    status, answer = sign_up(stack)
    if status != 200:
        problems.append(f"a sign-up after the resume answered {status}: {str(answer)[:200]}")
    r = op.run("resume-sign-up")
    if r.returncode != 0 or "not paused" not in r.stdout:
        problems.append(f"a resume with nothing paused exited {r.returncode}: {r.stdout[-200:]}")
    if count_on(stack, 0) != str(int(before) + 1):
        problems.append("a resume with nothing paused changed today's count")
    if sql(stack, "journal", "SELECT max(epoch) FROM journal") != started:
        problems.append("the exchange restarted")
    pil.check("O.5", "sign_up_stays_paused_past_midnight_until_resumed_and_the_days_count_comes_back", problems)


def health_format(op):
    problems = []
    r = op.run("health")
    if r.returncode != 0:
        problems.append(f"health exited {r.returncode}: {r.stderr[-500:]}")
    found = re.search(r"^format\s+head generation is record format ([0-9]+|none), last seal rule version ([0-9]+|none)$", r.stdout, re.MULTILINE)
    if found is None:
        problems.append(f"no line says the head generation's record format and the last seal's rule version: {r.stdout[-400:]}")
    else:
        fmt = sql(op.stack, "journal", "SELECT coalesce(line::jsonb ->> 'fmt', '1') FROM journal ORDER BY seq DESC LIMIT 1")
        if found.group(1) != fmt:
            problems.append(f"health says record format {found.group(1)}, the journal's last line says {fmt}")
    pil.check("O.6a", "health_shows_the_head_generations_record_format_and_the_last_seals_rule_version", problems)


def health(op):
    problems = []
    r = op.run("health")
    if r.returncode != 0:
        problems.append(f"health exited {r.returncode}: {r.stderr[-500:]}")
    for want in (r"writer\s+last record [0-9.]+ s ago", r"archive\s+[0-9]+ records not yet in a segment", r"clearing\s+last 20 batches: median [0-9]+ ms, slowest [0-9]+ ms",
                 r"mail today\s+sent [0-9]+, waiting [0-9]+, refused [0-9]+, failed tries [0-9]+", r"5xx last hour\s+front [0-9]+, Kratos [0-9]+",
                 r"disk\s+.*% used", r"memory\s+[0-9]+ MB free of [0-9]+ MB", r"load\s+[0-9.]+ [0-9.]+ [0-9.]+ on [0-9]+ CPUs?"):
        if not re.search(rf"^{want}", r.stdout, re.MULTILINE):
            problems.append(f"no line matches {want!r}")
    sent = re.search(r"sent ([0-9]+)", r.stdout)
    if sent is None or int(sent.group(1)) < 2:
        problems.append("health does not count the codes this check was mailed")
    if len(r.stdout.splitlines()) > 24:
        problems.append("health is longer than one screen")
    if problems:
        print(r.stdout, flush=True)
    pil.check("O.6", "health_shows_the_writer_clearing_mail_errors_disk_memory_and_load_on_one_screen", problems)


def leaderboard_commands(op, stack, operator, other):
    for command, user in (("operator", operator), ("clear-link", other), ("restore-link", other)):
        result = op.run(command, user["account"])
        if result.returncode != 0:
            k.fail(f"{command} failed with exit {result.returncode}: {result.stderr[-300:]}")
        account = user["account"]
        if command == "operator":
            query = f"SELECT operator::int FROM leaderboard_profile WHERE account=decode('{account}','hex')"
        else:
            query = f"SELECT count(*) FROM competition_link_override WHERE account=decode('{account}','hex')"
        want = "0" if command == "restore-link" else "1"
        if sql(stack, "identity", query) != want:
            k.fail(f"{command} did not update the competition record")
    print("PASS: operator, clear-link and restore-link update the identity store", flush=True)


STEP_SECRETS = ["14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8", "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d"]


def signed_step_file(tmp):
    directory = tmp / "format2"
    keys = [ed25519_rfc8032.secret_to_public(bytes.fromhex(s)).hex() for s in STEP_SECRETS]
    tool = [sys.executable, "-I", str(ROOT / "check" / "format2_step.py")]
    made = subprocess.run([*tool, "prepare", *keys, str(directory)], capture_output=True, text=True, check=False)
    if made.returncode != 0:
        k.fail(f"format2_step.py prepare exited {made.returncode}: {made.stderr[-300:]}")
    for asset in ("BTC", "USDT"):
        data = (directory / f"sign-{asset}.bin").read_bytes()
        for n, secret in enumerate(STEP_SECRETS, 1):
            (directory / f"{asset}.{n}.sig").write_bytes(ed25519_rfc8032.sign(bytes.fromhex(secret), data))
    made = subprocess.run([*tool, "assemble", str(directory)], capture_output=True, text=True, check=False)
    if made.returncode != 0:
        k.fail(f"format2_step.py assemble exited {made.returncode}: {made.stderr[-300:]}")
    return directory / "format2-step.json"


def format2_file(op, stack, tmp):
    problems = []
    good = signed_step_file(tmp)
    bad = tmp / "format2-bad.json"
    doc = json.loads(good.read_text())
    doc["funding"][0]["amount"] = str(int(doc["funding"][0]["amount"]) + 1)
    bad.write_text(json.dumps(doc))
    reached = op.log.read_text()
    r = op.run("format2-file", str(bad))
    if r.returncode == 0 or "does not verify" not in r.stderr:
        problems.append(f"a file whose signature does not verify exited {r.returncode}: {r.stderr[-300:]}")
    if op.log.read_text() != reached:
        problems.append("a file that does not verify reached the host")
    r = op.run("format2-file", str(good))
    if r.returncode != 0 or "placed" not in r.stdout:
        problems.append(f"a verified file exited {r.returncode}: {(r.stdout + r.stderr)[-300:]}")
    container = stack.compose("ps", "-q", "exchange").stdout.strip()
    user = subprocess.run(["docker", "inspect", "-f", "{{.Config.User}}", container], capture_output=True, text=True, check=False).stdout.strip()
    got = subprocess.run(["docker", "cp", f"{container}:/var/lib/fbx/format2-step.json", "-"], capture_output=True, check=False)
    if got.returncode != 0:
        problems.append(f"the exchange's data directory holds no format2-step.json: {got.stderr[-300:]!r}")
    else:
        with tarfile.open(fileobj=io.BytesIO(got.stdout)) as tar:
            member = tar.getmembers()[0]
            body = tar.extractfile(member).read()
        if body != good.read_bytes():
            problems.append("the placed file is not the verified file")
        if member.mode & 0o777 != 0o600 or f"{member.uid}:{member.gid}" != user:
            problems.append(f"the placed file is mode {member.mode & 0o777:o} of {member.uid}:{member.gid}, not 600 of the exchange's user {user}")
    pil.check("O.7", "format2_file_verifies_the_signed_file_before_the_host_and_puts_it_owner_only_in_the_exchanges_data_directory", problems)


def run(stack, tmp, keys):
    op = Operator(stack, tmp)
    refusals(op, tmp)
    mallory, error = pil.funded_user(stack, "mallory", True)
    if error:
        k.fail(error)
    bob, error = pil.funded_user(stack, "bob", False)
    if error:
        k.fail(error)
    place(stack, mallory, 2, "buy", pil.RESTING_PRICE)
    gone = place(stack, mallory, 3, "buy", pil.RESTING_PRICE)
    status, answer = pil.v1(stack, mallory["client"], "DELETE", f"/v1/orders/{gone}")
    if status != 200:
        k.fail(f"cancelling one order answered {status}: {answer}")
    place(stack, mallory, 4, "buy", MID)
    place(stack, bob, 1, "sell", MID)
    if not until(lambda: fills(stack) == 2):
        k.fail(f"the crossing pair made {fills(stack)} fills, not 2")
    status, made = pil.v1(stack, mallory["client"], "POST", "/v1/keys", {"scope": "trade", "ranges": []})
    if status != 200:
        k.fail(f"making a key answered {status}")
    key = keys / "mallory.json"
    page_e2e.private(key, json.dumps({"account": mallory["account"], "id": made["id"], "scope": "trade", "secret": made["secret"]}))
    who(op, stack, mallory, bob)
    stop(op, stack, mallory, bob, key, keys)
    start(op, stack, mallory, key)
    pause(op, stack)
    leaderboard_commands(op, stack, mallory, bob)
    health(op)
    health_format(op)
    format2_file(op, stack, tmp)
    told = "\n".join(op.said)
    shown = [line for line in told.splitlines() if re.search(r"[A-Za-z0-9._+-]+@[A-Za-z0-9-]+\.[A-Za-z]", line)]
    if shown or any(user["address"].split("@")[0] in told for user in (mallory, bob)):
        masked = [re.sub(r"[A-Za-z0-9._+-]+@[A-Za-z0-9-]+\.[A-Za-z]+", "<address>", line) for line in shown[:3]]
        k.fail(f"an operator command printed an address: {masked or 'a known account address'}")
    print("PASS: no command printed an email address", flush=True)


def main():
    for tool in ("docker", "openssl", "bash"):
        if shutil.which(tool) is None:
            k.fail(f"{tool} is required")
    pil.FILES = [*pil.FILES, "-f", str(ROOT / "check" / "pilot_ops.compose.yaml")]
    project = f"fbx-test-{time.strftime('%Y%m%dt%H%M%Sz', time.gmtime())}-{secrets.token_hex(4)}"
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        secrets_dir, fixture, invites_dir, keys = tmp / "secrets", tmp / "fixture", tmp / "invites", tmp / "keys"
        for d in (fixture, invites_dir, keys):
            d.mkdir(mode=0o700)
        subprocess.run([str(ROOT / "deploy" / "make-secrets.sh"), str(secrets_dir)], check=True, capture_output=True)
        page_e2e.feed_certificates(fixture)
        invites = invites_dir / "invites"
        invites.touch(mode=0o600)
        env = {**os.environ, "FBX_SECRETS": str(secrets_dir), "FBX_INVITES_DIR": str(invites_dir), "FBX_ENVIRONMENT": "certification",
               "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()), "FBX_PORT": "", "FBX_MAIL_PORT": "", "FBX_TAG": project,
               "FBX_PAGE_FIXTURE": str(fixture), "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc")}
        stack = pil.Stack(project, env, invites)
        try:
            stack.up()
            run(stack, tmp, keys)
        finally:
            stack.compose("down", "-v", "--remove-orphans", "--timeout", "5")
    ran = [n for n, _, _ in pil.results]
    sys.exit(1 if any(p for _, _, p in pil.results) or ran != WANT else 0)


if __name__ == "__main__":
    main()
