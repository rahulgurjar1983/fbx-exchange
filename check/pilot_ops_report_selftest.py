import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "deploy" / "aws" / "pilot-ops.sh"
HOST = "203.0.113.10"

SSH = """#!/bin/sh
printf '%s\\n' "$*" >> "$FAKE_SSH_LOG"
while [ "$#" -gt 0 ] && [ "$1" != sudo ]; do shift; done
[ "$1 $2" = "sudo -n" ] || { echo "the command is not run through sudo -n" >&2; exit 97; }
shift 2
exec sh -c "$*"
"""

DOCKER = """#!/bin/sh
printf '%s\\n' "$*" >> "$FAKE_DOCKER_LOG"
case "$1" in
  ps)
    case "$*" in
      *service=postgres*) echo pg ;;
      *service=exchange*) echo ex ;;
      *service=front*) echo fr ;;
      *service=kratos*) echo kr ;;
      *) echo id ;;
    esac
    ;;
  logs)
    for a in "$@"; do last="$a"; done
    case "$last" in
      ex) cat "$FAKE_LOGS/exchange.log" ;;
      fr) cat "$FAKE_LOGS/front.log" ;;
      kr) cat "$FAKE_LOGS/kratos.log" ;;
    esac
    ;;
  exec)
    db=""
    sql=""
    while [ "$#" -gt 0 ]; do
      case "$1" in
        -d) db="$2"; shift 2 ;;
        -c) sql="$2"; shift 2 ;;
        *) shift ;;
      esac
    done
    case "$sql" in
      *"FROM guest_account"*) cat "$FAKE_FIXTURES/guests.tsv" ;;
      *"FROM leaderboard_profile"*) cat "$FAKE_FIXTURES/operators.tsv" ;;
      *"FROM competition_network"*) cat "$FAKE_FIXTURES/networks.tsv" ;;
      *"value ~"*) cat "$FAKE_FIXTURES/smoke.tsv" ;;
      *"FROM journal"*"GROUP BY"*) cat "$FAKE_FIXTURES/agents_journal.tsv" ;;
      *"FROM page_error"*) cat "$FAKE_FIXTURES/page_errors.tsv" ;;
      *"FROM identities"*) cat "$FAKE_FIXTURES/identities.tsv" ;;
      *"identity_verifiable_addresses"*) cat "$FAKE_FIXTURES/verified.tsv" ;;
      *"identity_credential_types"*|*"identity_credentials"*) cat "$FAKE_FIXTURES/totp.tsv" ;;
      *"FROM account"*) cat "$FAKE_FIXTURES/accounts.tsv" ;;
      *"FROM journal"*) cat "$FAKE_FIXTURES/journal.tsv" ;;
      *) : ;;
    esac
    ;;
esac
"""

FIXTURES = {
    "identities.tsv": [
        "11111111-1111-1111-1111-111111111111|2026-12-29T10:00:00Z",
        "22222222-2222-2222-2222-222222222222|2026-12-29T10:05:00Z",
        "33333333-3333-3333-3333-333333333333|2026-12-29T10:30:00Z",
        "44444444-4444-4444-4444-444444444444|2026-12-29T11:00:00Z",
        "55555555-5555-5555-5555-555555555555|2026-12-29T11:10:00Z",
        "66666666-6666-6666-6666-666666666666|2026-12-29T11:20:00Z",
        "77777777-7777-7777-7777-777777777777|2026-12-29T11:30:00Z",
        "88888888-8888-8888-8888-888888888888|2026-12-29T11:40:00Z",
    ],
    "verified.tsv": [
        "11111111-1111-1111-1111-111111111111|2026-12-29T10:00:30Z",
        "22222222-2222-2222-2222-222222222222|2026-12-29T10:06:00Z",
        "44444444-4444-4444-4444-444444444444|2026-12-29T11:00:20Z",
        "55555555-5555-5555-5555-555555555555|2026-12-29T11:10:10Z",
        "66666666-6666-6666-6666-666666666666|2026-12-29T11:20:10Z",
        "77777777-7777-7777-7777-777777777777|2026-12-29T11:30:10Z",
        "88888888-8888-8888-8888-888888888888|2026-12-29T11:40:10Z",
    ],
    "totp.tsv": [
        "11111111-1111-1111-1111-111111111111|2026-12-29T10:01:00Z",
        "44444444-4444-4444-4444-444444444444|2026-12-29T11:01:00Z",
        "55555555-5555-5555-5555-555555555555|2026-12-29T11:10:30Z",
        "66666666-6666-6666-6666-666666666666|2026-12-29T11:20:30Z",
        "77777777-7777-7777-7777-777777777777|2026-12-29T11:30:30Z",
        "88888888-8888-8888-8888-888888888888|2026-12-29T11:40:30Z",
    ],
    "accounts.tsv": [
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa|11111111-1111-1111-1111-111111111111",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb|55555555-5555-5555-5555-555555555555",
        "cccccccccccccccccccccccccccccccc|66666666-6666-6666-6666-666666666666",
        "dddddddddddddddddddddddddddddddd|77777777-7777-7777-7777-777777777777",
        "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee|88888888-8888-8888-8888-888888888888",
    ],
    "journal.tsv": [
        "account_opened|aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa|2026-12-29T10:01:30Z",
        "faucet_credit|aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa|2026-12-29T10:02:00Z",
        "order_accepted|aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa|2026-12-29T10:05:00Z",
        "fill|aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa|2026-12-29T10:10:00Z",
        "account_opened|bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb|2026-12-29T11:11:00Z",
        "account_opened|cccccccccccccccccccccccccccccccc|2026-12-29T11:21:00Z",
        "faucet_credit|cccccccccccccccccccccccccccccccc|2026-12-29T11:22:00Z",
        "account_opened|dddddddddddddddddddddddddddddddd|2026-12-29T11:31:00Z",
        "faucet_credit|dddddddddddddddddddddddddddddddd|2026-12-29T11:32:00Z",
        "order_accepted|dddddddddddddddddddddddddddddddd|2026-12-29T11:35:00Z",
        "account_opened|eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee|2026-12-29T11:41:00Z",
        "faucet_credit|eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee|2026-12-29T11:42:00Z",
        "order_accepted|eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee|2026-12-29T11:45:00Z",
        "fill|eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee|2026-12-29T11:50:00Z",
        "account_opened|ffffffffffffffffffffffffffffffff|2026-12-29T11:00:00Z",
        "fill|ffffffffffffffffffffffffffffffff|2026-12-29T11:05:00Z",
    ],
    "page_errors.tsv": [
        "trade|503|unavailable|2",
        "sign-in|-|-|1",
    ],
}

EXCHANGE_LOG = "\n".join([
    '{"kind":"answer","route":"/v1/orders","method":"POST","status":409,"code":"book_full","account":"11111111111111111111111111111111"}',
    '{"kind":"answer","route":"/v1/orders","method":"POST","status":409,"code":"book_full","account":"22222222222222222222222222222222"}',
    '{"kind":"answer","route":"/v1/orders/{id}","method":"DELETE","status":409,"code":"unknown_order","account":null}',
    '{"kind":"answer","route":"/v1/feedback","method":"POST","status":429,"code":"feedback_rate","account":null}',
    '{"kind":"answer","route":"/v1/signup","method":"POST","status":429,"code":"signup_rate","account":null}',
    '{"kind":"answer","route":"/v1/faucet","method":"POST","status":429,"code":"signup_rate","account":null}',
    '{"kind":"answer","route":"/v1/orders","method":"POST","status":503,"code":"records_unavailable","account":"33333333333333333333333333333333"}',
    '{"kind":"answer","route":"/v1/markets","method":"GET","status":200,"code":null,"account":null}',
    '{"kind":"answer","route":"/v1/feedback","method":"POST","status":400,"code":"feedback","account":null}',
    "not json",
    '{"kind":"answer","route":"/v1/orders","method":"POST","status":400,"code":"body","account":"44444444444444444444444444444444","extra":"secret-body-ignore"}',
]) + "\n"

AGENT_FIXTURES = {
    "guests.tsv": [
        "01000000000000000000000000000001|active|t||01000000-0000-0000-0000-000000000001",
        "02000000000000000000000000000002|active|f||02000000-0000-0000-0000-000000000002",
        "03000000000000000000000000000003|active|t||03000000-0000-0000-0000-000000000003",
        "04000000000000000000000000000004|upgraded|f|99999999-9999-9999-9999-999999999990|04000000-0000-0000-0000-000000000004",
        "05000000000000000000000000000005|active|t||05000000-0000-0000-0000-000000000005",
        "06000000000000000000000000000006|active|t||06000000-0000-0000-0000-000000000006",
        "07000000000000000000000000000007|active|f||07000000-0000-0000-0000-000000000007",
        "08000000000000000000000000000008|active|t|88888888-8888-8888-8888-888888888880|08000000-0000-0000-0000-000000000008",
    ],
    "operators.tsv": ["05000000000000000000000000000005"],
    "networks.tsv": [
        "01000000-0000-0000-0000-000000000001|203.0.113.0/24",
        "02000000-0000-0000-0000-000000000002|2001:db8:5::/48",
        "03000000-0000-0000-0000-000000000003|203.0.113.0/24",
        "06000000-0000-0000-0000-000000000006|10.2.3.0/24",
        "07000000-0000-0000-0000-000000000007|198.51.100.0/24",
        "08000000-0000-0000-0000-000000000008|203.0.113.0/24",
    ],
    "smoke.tsv": ["88888888-8888-8888-8888-888888888880"],
    "agents_journal.tsv": [
        "account_opened|01000000000000000000000000000001|2026-12-28|1",
        "order_accepted|01000000000000000000000000000001|2026-12-28|2",
        "fill|01000000000000000000000000000001|2026-12-28|1",
        "order_accepted|01000000000000000000000000000001|2026-12-29|1",
        "account_opened|02000000000000000000000000000002|2026-12-28|1",
        "order_accepted|02000000000000000000000000000002|2026-12-28|1",
        "account_opened|03000000000000000000000000000003|2026-12-29|1",
        "account_opened|04000000000000000000000000000004|2026-12-29|1",
        "order_accepted|04000000000000000000000000000004|2026-12-29|1",
        "fill|04000000000000000000000000000004|2026-12-29|1",
        "account_opened|05000000000000000000000000000005|2026-12-29|1",
        "order_accepted|05000000000000000000000000000005|2026-12-29|9",
        "fill|05000000000000000000000000000005|2026-12-29|4",
        "account_opened|06000000000000000000000000000006|2026-12-29|1",
        "order_accepted|06000000000000000000000000000006|2026-12-29|1",
        "account_opened|07000000000000000000000000000007|2026-12-28|1",
        "account_opened|08000000000000000000000000000008|2026-12-29|1",
        "account_opened|ffffffffffffffffffffffffffffffff|2026-12-29|1",
        "order_accepted|ffffffffffffffffffffffffffffffff|2026-12-29|5",
    ],
}

AGENT_EXCHANGE_LOG = "\n".join([
    '2026-12-29T09:00:00.100000000Z {"kind":"answer","route":"/v1/guest","method":"POST","status":429,"code":"guest_rate"}',
    '2026-12-29T09:00:01.100000000Z {"kind":"answer","route":"/v1/guest","method":"POST","status":429,"code":"guest_rate"}',
    '2026-12-29T09:00:02.100000000Z {"kind":"answer","route":"/v1/guest","method":"POST","status":429,"code":"rate"}',
    '2026-12-29T09:00:03.100000000Z {"kind":"answer","route":"/v1/guest/browser","method":"POST","status":429,"code":"guest_rate"}',
    '2026-12-28T09:00:04.100000000Z {"kind":"answer","route":"/v1/guest","method":"POST","status":409,"code":"faucet_closed"}',
    '2026-12-29T09:00:05.100000000Z {"kind":"answer","route":"/v1/guest","method":"POST","status":200,"code":null}',
    '2026-12-29T09:00:06.100000000Z {"kind":"answer","route":"/v1/guest/upgrade","method":"POST","status":429,"code":"guest_rate"}',
    '2026-12-29T09:00:07.100000000Z {"kind":"answer","route":"/v1/orders","method":"POST","status":429,"code":"guest_rate"}',
    '2026-12-29T09:00:08.100000000Z {"kind":"guest_cap","route":"/v1/guest","cap":"api_day"}',
    '2026-12-29T09:00:09.100000000Z {"kind":"guest_cap","route":"/v1/guest","cap":"api_day"}',
    '2026-12-28T09:00:10.100000000Z {"kind":"guest_cap","route":"/v1/guest/browser","cap":"day"}',
    '{"kind":"answer","route":"/v1/guest","method":"POST","status":429,"code":"guest_rate"}',
    "not json",
]) + "\n"
OURS_FILE = "# our own networks\n198.51.100.0/24\n"
MACHINE_FETCHES = (
    ("/llms.txt", "Mozilla/5.0 (compatible; GPTBot/1.2; +https://openai.com/gptbot)", "8.8.4.4"),
    ("/llms.txt", "python-requests/2.31.0", "8.8.4.5"),
    ("/openapi.json", "python-requests/2.31.0", "8.8.4.5"),
    ("/llms.txt", "curl/8.5.0", "10.1.2.3"),
    ("/llms.txt", "curl/8.5.0", "198.51.100.9"),
    ("/openapi.json", "curl/8.5.0", "198.51.100.9"),
)
FRONT_LOG = '{"status":502}\n{"status":200}\n{"status":503}\n{"msg":"x"}\n'


def fail(message):
    sys.exit(f"FAIL: {message}")


class Op:
    def __init__(self, tmp):
        self.tmp = tmp
        self.bin = tmp / "bin"
        self.deploy = tmp / "deploy"
        self.config = tmp / "config"
        self.fixtures = tmp / "fixtures"
        self.logs = tmp / "logs"
        for d in (self.bin, self.deploy, self.config, self.fixtures, self.logs):
            d.mkdir()
        (self.bin / "ssh").write_text(SSH)
        (self.bin / "ssh").chmod(0o755)
        (self.bin / "docker").write_text(DOCKER)
        (self.bin / "docker").chmod(0o755)
        shutil.copy(ROOT / "deploy" / "aws" / "pilot-kratos-admin.sh", self.deploy)
        (self.config / "pilot-exchange-known_hosts").write_text(f"{HOST} ssh-ed25519 AAAA\n")
        for name, lines in FIXTURES.items():
            (self.fixtures / name).write_text("\n".join(lines) + "\n")
        (self.logs / "exchange.log").write_text(EXCHANGE_LOG)
        (self.logs / "front.log").write_text(FRONT_LOG)
        (self.logs / "kratos.log").write_text("")
        self.ssh_log = tmp / "ssh.log"
        self.docker_log = tmp / "docker.log"
        self.ssh_log.touch()
        self.docker_log.touch()

    def run(self, *args, env=None):
        env = {**os.environ, **(env or {}), "PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE_SSH_LOG": str(self.ssh_log),
               "FAKE_DOCKER_LOG": str(self.docker_log), "FAKE_FIXTURES": str(self.fixtures), "FAKE_LOGS": str(self.logs),
               "FBX_PILOT_CONFIG": str(self.config), "FBX_DEPLOY_DIR": str(self.deploy), "FBX_PROJECT": "fbx"}
        return subprocess.run(["bash", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=120, check=False,
                              stdin=subprocess.DEVNULL)


def compact(out):
    return [" ".join(line.split()) for line in out.splitlines() if line.strip()]


def check_funnel(op):
    r = op.run("funnel", "3")
    if r.returncode != 0:
        fail(f"funnel exited {r.returncode}: {r.stderr[-400:]}")
    lines = compact(r.stdout)
    head = next((line for line in lines if line.startswith("Sign-up to fill, last 3 h")), None)
    if head is None:
        fail(f"funnel has no heading: {lines[:5]}")
    rows = {}
    for line in lines:
        m = re.match(r"^(\d{4}-\d{2}-\d{2}T\d{2})Z (\d+) (\d+) (\d+) (\d+) (\d+) (\d+) (\d+)$", line)
        if m:
            rows[m.group(1)] = [int(n) for n in m.groups()[1:]]
    want = {"2026-12-29T10": [3, 2, 1, 1, 1, 1, 1], "2026-12-29T11": [5, 5, 5, 4, 3, 2, 1]}
    if rows != want:
        fail(f"funnel rows are {rows}, not {want}: {lines}")
    total = next((line for line in lines if line.startswith("total ")), None)
    if total != "total 8 7 6 5 4 3 2":
        fail(f"funnel total is {total!r}, not the cohort sums: {lines}")
    stops = {}
    for line in lines:
        m = re.match(r"^after (sign-up|email code|authenticator|account|test money|first order) (\d+)$", line)
        if m:
            stops[m.group(1)] = int(m.group(2))
    want_stops = {"sign-up": 1, "email code": 1, "authenticator": 1, "account": 1, "test money": 1, "first order": 1}
    if stops != want_stops:
        fail(f"funnel stops are {stops}, not {want_stops}: {lines}")
    medians = {}
    for line in lines:
        m = re.match(r"^(.+) -> (.+?) ([0-9.]+) s$", line)
        if m:
            medians[(m.group(1), m.group(2))] = float(m.group(3))
    want_medians = {
        ("sign-up", "email code"): 10.0,
        ("email code", "authenticator"): 20.0,
        ("authenticator", "account"): 30.0,
        ("account", "test money"): 60.0,
        ("test money", "first order"): 180.0,
        ("first order", "first fill"): 300.0,
    }
    if medians != want_medians:
        fail(f"funnel medians are {medians}, not {want_medians}: {lines}")
    docker = op.docker_log.read_text()
    if "interval '3 hours'" not in docker:
        fail("funnel 3 did not ask the database for a three-hour window")
    for secret in ("11111111-1111-1111-1111-111111111111", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "@", "example.test"):
        if secret in r.stdout or secret in r.stderr:
            fail(f"funnel printed {secret!r}")
    if re.search(r"\b(?:\d{1,3}\.){3}\d{1,3}\b", r.stdout):
        fail("funnel printed an address")
    print("PASS: funnel shows the sign-up-to-fill cohort per hour and in total, stop points and medians, with no ids or addresses")


def check_errors(op):
    r = op.run("errors", "2")
    if r.returncode != 0:
        fail(f"errors exited {r.returncode}: {r.stderr[-400:]}")
    lines = compact(r.stdout)
    section = None
    found = {"4xx": set(), "429": set(), "5xx": set(), "page": set()}
    extras = {}
    for line in lines:
        if line.startswith("4xx"):
            section = "4xx"
            continue
        if line.startswith("429"):
            section = "429"
            continue
        if line.startswith("5xx"):
            section = "5xx"
            continue
        if line.startswith("page errors"):
            section = "page"
            extras["page_total"] = int(line.split(":", 1)[1].strip())
            continue
        if line.startswith("front 5xx"):
            extras["front"] = int(line.split(":", 1)[1].strip())
            continue
        if section == "429":
            m = re.match(r"^(\S+) (/\S*) (\d+)$", line)
            if m:
                found["429"].add(m.groups())
        elif section in ("4xx", "5xx"):
            m = re.match(r"^(\d{3}) (\S+) (/\S*) (\d+)$", line)
            if m:
                found[section].add(m.groups())
        elif section == "page":
            m = re.match(r"^(\S+) (\S+) (\S+) (\d+)$", line)
            if m:
                found["page"].add(m.groups())
    want4 = {("400", "body", "/v1/orders", "1"), ("400", "feedback", "/v1/feedback", "1"),
             ("409", "book_full", "/v1/orders", "2"), ("409", "unknown_order", "/v1/orders/{id}", "1")}
    want5 = {("503", "records_unavailable", "/v1/orders", "1")}
    want429 = {("feedback_rate", "/v1/feedback", "1"), ("signup_rate", "/v1/signup", "1"), ("signup_rate", "/v1/faucet", "1")}
    wantpage = {("trade", "503", "unavailable", "2"), ("sign-in", "-", "-", "1")}
    for name, got, want in (("4xx", found["4xx"], want4), ("5xx", found["5xx"], want5), ("429", found["429"], want429),
                            ("page", found["page"], wantpage)):
        if got != want:
            fail(f"errors {name} are {sorted(got)}, not {sorted(want)}: {lines}")
    if extras.get("page_total") != 3 or extras.get("front") != 2:
        fail(f"errors page totals or front 5xx are {extras}: {lines}")
    docker = op.docker_log.read_text()
    if "interval '2 hours'" not in docker:
        fail("errors 2 did not ask the database for a two-hour window")
    for secret in ("secret-body-ignore", "11111111111111111111111111111111", "@", "example.test", "203.0.113"):
        if secret in r.stdout or secret in r.stderr:
            fail(f"errors printed {secret!r}")
    if re.search(r"\b(?:\d{1,3}\.){3}\d{1,3}\b", r.stdout):
        fail("errors printed an address")
    print("PASS: errors counts every refusal code by status, route and limit, page errors by view/status/code, and front 5xx")


def check_refusals(op):
    before_ssh = len(op.ssh_log.read_text().splitlines())
    for args in (("funnel", "0"), ("funnel", "abc"), ("funnel", "721"), ("errors", "0"), ("errors", "1000"), ("errors", "x"), ("agents", "0"), ("agents", "721"), ("agents", "x")):
        r = op.run(*args)
        if r.returncode == 0 or "usage" not in r.stderr:
            fail(f"{args} exited {r.returncode}: {r.stderr[-200:]}")
    if len(op.ssh_log.read_text().splitlines()) != before_ssh:
        fail("a refused hour count reached the host")
    print("PASS: funnel and errors refuse a bad hour count before the host")


def check_agents(op):
    import time
    import runpy
    api = runpy.run_path(str(ROOT / "deploy" / "aws" / "pilot-visitors.py"))
    shutil.copy(ROOT / "deploy" / "aws" / "pilot-visitors.py", op.deploy)
    for name, lines in AGENT_FIXTURES.items():
        (op.fixtures / name).write_text("\n".join(lines) + "\n")
    (op.logs / "exchange.log").write_text(AGENT_EXCHANGE_LOG)
    ours = op.tmp / "ours-networks"
    ours.write_text(OURS_FILE)
    counter = op.tmp / "visitors.sqlite"
    seen = int(time.time()) - 3600
    counts = api["Counts"](counter, seen, ours=ours)
    for path, agent, address in MACHINE_FETCHES:
        counts.observe(seen, path, address, agent, "")
    counts.db.close()
    today = time.strftime("%Y-%m-%d", time.gmtime(seen))
    r = op.run("agents", "5", env={"FBX_OURS_NETWORKS": str(ours), "FBX_VISITOR_DATABASE": str(counter)})
    if r.returncode != 0:
        fail(f"agents exited {r.returncode}: {r.stderr[-400:]}")
    lines = compact(r.stdout)
    if not any(line.startswith("Agent funnel, last 5 h") for line in lines):
        fail(f"agents has no heading: {lines[:5]}")
    group = None
    tables = {"outside": {}, "ours": {}}
    for line in lines:
        if line in ("outside:", "ours:"):
            group = line[:-1]
            continue
        m = re.match(r"^(\d{4}-\d{2}-\d{2}|total) (\d+) (\d+) (\d+) (\d+) (\d+) (\d+)$", line)
        if m and group:
            tables[group][m.group(1)] = [int(n) for n in m.groups()[1:]]
    want = {
        "outside": {"2026-12-28": [1, 1, 2, 1, 1, 0], "2026-12-29": [1, 1, 1, 1, 0, 1], "total": [2, 2, 3, 2, 1, 1]},
        "ours": {"2026-12-28": [0, 1, 0, 0, 0, 0], "2026-12-29": [3, 0, 2, 1, 0, 0], "total": [3, 1, 2, 1, 0, 0]},
    }
    if tables != want:
        fail(f"agents tables are {tables}, not {want}: {lines}")
    refused = set()
    for line in lines:
        m = re.match(r"^(\d{4}-\d{2}-\d{2}) (API|browser) (\d{3}) (\S+) (\d+)$", line)
        if m:
            refused.add(m.groups())
    want_refused = {("2026-12-29", "API", "429", "guest_rate", "2"), ("2026-12-29", "API", "429", "rate", "1"),
                    ("2026-12-29", "browser", "429", "guest_rate", "1"), ("2026-12-28", "API", "409", "faucet_closed", "1")}
    if refused != want_refused:
        fail(f"agents refusals are {sorted(refused)}, not {sorted(want_refused)}: {lines}")
    caps = set()
    for line in lines:
        m = re.match(r"^(\d{4}-\d{2}-\d{2}) (API|browser) (api_day|day) (\d+)$", line)
        if m:
            caps.add(m.groups())
    want_caps = {("2026-12-29", "API", "api_day", "2"), ("2026-12-28", "browser", "day", "1")}
    if caps != want_caps:
        fail(f"agents daily quota refusals are {sorted(caps)}, not {sorted(want_caps)}: {lines}")
    files = set()
    for line in lines:
        m = re.match(r"^(\d{4}-\d{2}-\d{2}) (/\S*) (\S+) (\d+)$", line)
        if m and m.group(2) in ("/llms.txt", "/openapi.json"):
            files.add(m.groups())
    want_files = {(today, "/llms.txt", "GPTBot", "1"), (today, "/llms.txt", "python-requests", "1"),
                  (today, "/openapi.json", "python-requests", "1")}
    if files != want_files:
        fail(f"agents machine files are {sorted(files)}, not {sorted(want_files)}: {lines}")
    if "ours excluded 3" not in lines:
        fail(f"agents does not say how many machine fetches were ours: {lines}")
    hour = time.strftime("%Y-%m-%d %H:00", time.gmtime(seen // 3600 * 3600))
    if f"ours split counted from {hour} UTC" not in " ".join(lines):
        fail(f"agents does not say from which hour ours are split: {lines}")
    if not any(line.startswith("distinct API keys used per day by client family: not recorded") for line in lines):
        fail(f"agents does not say distinct keys by family are not recorded: {lines}")
    docker = op.docker_log.read_text()
    if "interval '5 hours'" not in docker or "default_transaction_read_only=on" not in docker:
        fail("agents 5 did not ask the database read-only for a five-hour window")
    for secret in ("01000000000000000000000000000001", "01000000-0000-0000-0000-000000000001", "203.0.113", "10.2.3",
                   "198.51.100", "8.8.4", "10.1.2.3", "2001:db8", "smoke-", "@", "example.test", "Mozilla", "python-requests/2"):
        if secret in r.stdout or secret in r.stderr:
            fail(f"agents printed {secret!r}")
    if re.search(r"\b(?:\d{1,3}\.){3}\d{1,3}\b", r.stdout):
        fail("agents printed an address")
    print("PASS: agents counts guest keys, orders, fills, return days and upgrades ours versus outside, refusals by reason, machine-file fetches by client family, with no ids or addresses")


def check_front_counts_machine_files():
    text = (ROOT / "deploy" / "aws" / "Caddyfile.pilot.j2").read_text()
    for path in ("/llms.txt", "/llms-full.txt", "/agents/", "/openapi.json", "/api-index.json", "/robots.txt",
                 "/sitemap.xml", "/.well-known/api-catalog", "/skill.md"):
        if not re.search(rf"^\s+{re.escape(path)} {re.escape(path)}$", text, re.M):
            fail(f"the front proxy does not send {path} to the visitor counter")
    print("PASS: the front proxy sends every machine-readable file to the visitor counter")


def main():
    for tool in ("bash", "sh", "cat"):
        if shutil.which(tool) is None:
            fail(f"{tool} is required")
    with tempfile.TemporaryDirectory() as tmp:
        op = Op(Path(tmp))
        check_refusals(op)
        check_funnel(op)
        check_errors(op)
        check_agents(op)
        check_front_counts_machine_files()
    print("PASS: pilot-ops funnel, errors and agents read the fixtures with no address or email")


if __name__ == "__main__":
    main()
