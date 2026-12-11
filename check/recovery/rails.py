import base64
import http.client
import json
import os
import re
import shutil
import signal
import ssl
import subprocess
import sys
import time
from decimal import Decimal
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(ROOT / "check"))

VECTOR_OPERATORS = ("14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
                    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d")
RAILS = ("BTC/bitcoin", "ETH/ethereum", "USDT/ethereum")
LINES = 28
SEAT = "0000000000000000000000000000a001"
CUSTODY_HOLDER = "00000000000000000000000000000001"
ORDER_CLIENT_ID = 328
FEEDBACK = "rails recovery retention probe"
EARLY = "the rail stays paused until this exchange finishes checking the archive from the beginning"
MARKED = "the rail stays paused because the exchange has an archive breach marker"
MARKER_FILE = "recovery-pending"
BREACH_FILE = "archive-breach"
REMOVE_BREACH = "rm -- /var/lib/fbx/archive-breach && sync -f /var/lib/fbx"
WRITE_PROBE = "touch /var/lib/fbx/probe && rm -- /var/lib/fbx/probe"
NOTE_WALK = "public.fbx_note_walk(bigint, bigint, bytea, bigint, bytea, text)"
BUCKET = "fbx-rails-journal"
VECTOR = ROOT / "crates" / "fbx-journal" / "tests" / "record_lines_mainnet.json"
HOSTS = {"rails-primary": ("fbx-exchange-rails-p", "fbx-backup-rails-p"), "rails-restored": ("fbx-exchange-rails-r", "fbx-backup-rails-r")}
ORDER = [("rails.stack", "rails.writable"), ("rails.authorize_refused_while_running", "rails.custody_refused"),
         ("rails.wal_archiving", "rails.wal_archiving"),
         ("rails.pause_before_backup", "rails.paused"), ("rails.backup", "rails.backed_up"), ("rails.ran_past_the_backup", "rails.ahead"),
         ("rails.disaster", "rails.lost"), ("rails.R1_fence", "R1"), ("rails.R3_unseal", "R4"), ("rails.R4_restore_database", "R5"),
         ("rails.R4_recovery_marked", "rails.marker_present"), ("rails.R5_postgres", "R6"), ("rails.R6_catch_up", "rails.catch_up"),
         ("rails.R7_verify", "R2"), ("rails.R8_suspend_keys", "R7b"),
         ("rails.listeners_refused_with_prebackup_pauses", "rails.listeners_closed"), ("rails.feedback_retained", "rails.feedback_retained"),
         ("rails.pause_by_tool_then_serve", "rails.paused"), ("rails.listeners_served_after_fresh_pauses", "rails.listeners_open"),
         ("rails.feedback_expired", "rails.feedback_expired"), ("rails.R12_full_walk", "R12"),
         ("rails.two_key_resume_accepted", "rails.accepted"), ("rails.first_order_accepted", "rails.first_order_accepted"),
         ("rails.first_custody_accepted", "rails.first_custody_accepted"), ("rails.recovery_times", "rails.recovery_times"),
         ("rails.early_resume_refused", "rails.early"),
         ("rails.breach_marker_written_database_write_fails", "rails.unrecorded"), ("rails.marker_honoured_after_clean_audit", "rails.marked"),
         ("rails.removal_then_resume_accepted", "rails.accepted")]


class Refused(Exception):
    pass


def need(ok, why):
    if not ok:
        raise Refused(why)


def verify_recovering(status, body):
    need(status == 503 and isinstance(body, dict) and body.get("code") == "recovering" and body.get("outcome") == "not_applied",
         f"the restored exchange did not answer the typed 503 recovering: {status} {body}")


def verify_open(status):
    need(status == 200, f"the exchange did not serve after the fresh operator pauses: {status}")


def verify_paused_records(lines, after):
    records = [json.loads(line) for line in lines]
    need(len(records) == len(RAILS) and sorted(r["body"].get("rail") for r in records) == sorted(RAILS)
         and all(r["seq"] > after and r["kind"] == "rail_paused" and r["body"].get("cause") == "operator"
                 and len(r["body"].get("operators", [])) == 1 for r in records),
         f"the journal does not hold one one-key operator pause per rail after {after}: {lines}")
    return records


def verify_listener_probes(answers, recovering):
    for name in ("public", "custody", "operator"):
        status, body = answers[name]
        try:
            if recovering and name == "operator":
                need(status == 503, f"HEAD identity answered {status} during recovery")
            elif recovering:
                verify_recovering(status, body)
            else:
                verify_open(status)
        except Refused as error:
            raise Refused(f"{name}: {error}") from error


def verify_early_refusal(rc, text):
    need(rc != 0 and "409" in text and EARLY in text, f"the restored exchange did not refuse the early two-key resume: {rc} {text[-400:]}")


def verify_marker_refusal(rc, text):
    need(rc != 0 and "409" in text and MARKED in text, f"the exchange did not refuse a resume while the breach marker stood: {rc} {text[-400:]}")


def verify_resume_accepted(rc, text):
    answer = text.split("journaled: ", 1)[1] if "journaled: " in text else ""
    try:
        first = json.loads(answer.strip().splitlines()[0]).get("first") is True
    except (ValueError, IndexError, AttributeError):
        first = False
    need(rc == 0 and first, f"the two-key resume was not accepted: {rc} {text[-400:]}")


def verify_breach_unrecorded(marker_rc, latched):
    need(marker_rc == 0 and latched == "0",
         f"the breach must leave its marker and no database latch (marker rc {marker_rc}, database latches {latched})")


def verify_marker(present_rc, wanted):
    need((present_rc == 0) == wanted, f"the {MARKER_FILE} marker is {'absent' if wanted else 'present'}; it must be {'present' if wanted else 'absent'}")


def verify_writable(rc, out):
    need(rc == 0, f"the exchange user cannot create and remove a file in its data volume: {rc} {out[-300:]}")


def verify_live_recovering(status, body):
    need(status == 200 and isinstance(body, dict) and body.get("state") == "recovering",
         f"GET /v1/live did not say the process answers and is recovering: {status} {body}")


def verify_custody_refused(status, body):
    try:
        verify_recovering(status, body)
    except Refused as error:
        raise Refused(f"custody authorize with a running rail: {error}") from error


def verify_recovered_order(status, body, generation, after):
    answer = body if isinstance(body, dict) else {}
    order = answer.get("order")
    mark = answer.get("watermark")
    need(status == 200 and answer.get("reply") == "accepted" and type(order) is int and order > after
         and isinstance(mark, dict) and mark.get("gen") == generation
         and type(mark.get("seq")) is int and mark["seq"] >= order,
         f"the enrolled seat's new order was missing or refused: {status} {body}")
    return order


def verify_archiving(failed_count, last_failed_wal, switched, archived):
    need(bool(archived) and archived >= switched
         and (failed_count == 0 or (bool(last_failed_wal) and last_failed_wal < archived)),
         f"WAL archiving is failing before the catch-up: switched {switched}, last archived {archived or 'none'}, "
         f"{failed_count} failed, last failed {last_failed_wal or 'none'}")


def recovered_order(m, send, generation, after, seconds):
    status, answer, waited = m.through_resuming(send, seconds)
    return verify_recovered_order(status, answer, generation, after), status, answer, waited


def verify_caught_up(status, body):
    need(status == 200 and isinstance(body, dict) and body.get("state") == "serving",
         f"the primary did not finish journaling the scheduled times missed since the vector's launch: {status} {body}")


def primary_caught_up(m, probe, seconds):
    status, body, waited = m.through_resuming(probe, seconds)
    verify_caught_up(status, body)
    return waited


def verify_recovered_authorize(status, body, generation, after, token):
    answer = body if isinstance(body, dict) else {}
    position = answer.get("position")
    need(status == 200 and answer.get("first") is True and answer.get("fence") == token
         and isinstance(position, dict) and position.get("generation") == generation
         and type(position.get("seq")) is int and position["seq"] > after,
         f"the new custody authorization was missing or refused: {status} {body}")
    return position["seq"]


def verify_recovered_record(record, generation, seq, kind, account, fields):
    need(isinstance(record, dict)
         and (record.get("gen"), record.get("seq"), record.get("kind"), record.get("account")) == (generation, seq, kind, account)
         and isinstance(record.get("body"), dict) and all(record["body"].get(k) == v for k, v in fields.items()),
         f"the archive is missing {kind} for {account} at {generation}:{seq} with {fields}")


def verify_feedback_count(rc, output, wanted):
    need(rc == 0 and output.strip() == str(wanted),
         f"expected {wanted} planted feedback rows, got exit {rc} and {output!r}")


def recovery_times(disaster, order, custody):
    need(all(type(t) in (int, float) for t in (disaster, order, custody)) and disaster < order <= custody,
         "the rails run is missing a valid disaster, order or custody acceptance timestamp")
    return {"disaster_at": disaster, "order_accepted_at": order, "custody_accepted_at": custody,
            "order_rto_seconds": round(order - disaster, 3), "custody_rto_seconds": round(custody - disaster, 3)}


def authorize_body(lines, token):
    record = next(json.loads(line) for line in lines if '"kind":"attempt_authorized"' in line)
    body = record["body"]
    del body["fence"]
    return {**body, "holder": CUSTODY_HOLDER, "token": token}


def verify_backed_up(rc, out):
    need(rc == 0 and "backup command end: completed successfully" in out, f"the drill's full backup failed: {rc} {out[-300:]}")


def verify_archive_ahead_of_backup(backup_head, journal_head):
    need(isinstance(journal_head, int) and journal_head > backup_head,
         f"the exchange wrote nothing after the backup (backup head {backup_head}, journal head {journal_head}): catch-up would have nothing to fetch")


def verify_lost(volumes, secrets_left):
    need(not volumes and not secrets_left, f"the drill's primary still has volumes {volumes} or secrets ({secrets_left})")


def verify_catch_up(rc, head, h_archive, appended):
    need(rc == 0 and head is not None and head == h_archive and isinstance(appended, int) and appended > 0,
         f"catch-up exit {rc}, head {head} against the archive's {h_archive}, {appended} records appended: the restore must fetch what the backup missed")


def ssh_string(data):
    return len(data).to_bytes(4, "big") + data


def public_of(seed):
    der = bytes.fromhex("302e020100300506032b657004220420") + seed
    out = subprocess.run(["openssl", "pkey", "-inform", "DER", "-pubout", "-outform", "DER"], input=der, capture_output=True, check=True, timeout=60).stdout
    return out[-32:]


def openssh_key(secret_hex, comment):
    seed = bytes.fromhex(secret_hex)
    public = public_of(seed)
    blob = ssh_string(b"ssh-ed25519") + ssh_string(public)
    private = bytes([0, 0, 0, 7, 0, 0, 0, 7]) + blob + ssh_string(seed + public) + ssh_string(comment.encode())
    pad = 1
    while len(private) % 8:
        private += bytes([pad])
        pad += 1
    body = b"openssh-key-v1\0" + ssh_string(b"none") + ssh_string(b"none") + ssh_string(b"") + (1).to_bytes(4, "big") + ssh_string(blob) + ssh_string(private)
    text = base64.b64encode(body).decode()
    wrapped = "\n".join(text[i:i + 70] for i in range(0, len(text), 70))
    return (f"-----BEGIN OPENSSH PRIVATE KEY-----\n{wrapped}\n-----END OPENSSH PRIVATE KEY-----\n",
            f"ssh-ed25519 {base64.b64encode(blob).decode()} {comment}\n")


def journal_lines(path=VECTOR):
    document = json.loads(Path(path).read_text())
    return [item["line"] for item in document["journals"][0]["lines"]]


def journal_sql(lines):
    lines = lines[:LINES]
    return "".join(["\\set ON_ERROR_STOP on\n", "SELECT fbx_acquire('rails-drill', 10000) AS epoch \\gset\n",
                    "SELECT fbx_append(:epoch, ARRAY[", ",".join(f"$fbx${line}$fbx$" for line in lines), "]);\n",
                    "SELECT fbx_release(:epoch);\n"])


class Drill:
    def __init__(self, m):
        self.m = m
        self.primary = f"{m.TAG}m"
        self.restored = f"{m.TAG}n"
        self.project = self.primary
        self.host = "rails-primary"
        self.work = m.RIG / "rails"
        self.hold = None
        self.agent = None
        self.held = False
        self.pin = self.work / "journal.pin"

    def env(self, host, secrets):
        m = self.m
        for name, (records, backup) in HOSTS.items():
            m.HOST_USERS[name], m.BACKUP_USERS[name] = records, backup
        env = m.stack_env(secrets, self.work / "invites", host)
        env.update({"FBX_RAILS_DIR": str(self.work), "FBX_RAILS_CUSTODY_SPKI": self.spki["client"],
                    "FBX_RAILS_OPERATOR_SPKI": self.spki["operator"], "FBX_RAILS_VERIFIER_SPKI": self.spki["verifier"]})
        return env

    def extra(self, held=None):
        files = [HERE / "rails.compose.yaml"]
        if self.held if held is None else held:
            files.append(HERE / "rails.held.compose.yaml")
        return files

    def dc(self, *args, check=True, timeout=1800, stdin=None, project=None):
        return self.m.run(["docker", "compose", "-p", project or self.project, *self.m.files(self.extra()), *args],
                          env=self.stack_env, check=check, timeout=timeout, stdin=stdin)

    def compose_text(self, project):
        return " ".join(["-p", project, *self.m.files(self.extra(False))])

    def exchange_sh(self, script):
        r = self.dc("run", "--rm", "--no-deps", "-T", "--entrypoint", "/bin/sh", "exchange", "-ec", script, check=False, timeout=300)
        return r.returncode, r.stdout + r.stderr

    def exchange(self, *args, timeout=3600):
        return self.dc("run", "--rm", "--no-deps", "-T", "exchange", *args, check=False, timeout=timeout)

    def psql(self, statement, database="journal"):
        return self.dc("exec", "-T", "postgres", "psql", "-X", "-At", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", database, "-c", statement, check=False, timeout=300)

    def identity_stack(self):
        stack = self.m.pil.Stack(self.project, self.stack_env, self.work / "invites" / "invites")
        stack.base = f"http://127.0.0.1:{self.port(8081)}"
        stack.auth = stack.base + "/auth"
        answer = self.dc("port", "mailpit", "8025", check=False, timeout=120)
        address = answer.stdout.strip()
        need(answer.returncode == 0 and re.fullmatch(r"127\.0\.0\.1:\d+", address),
             f"the rails stack did not publish Mailpit: {answer.stderr}")
        stack.mailpit = f"http://{address}"
        return stack

    def evidence(self, name, observation):
        (self.work / "evidence" / name).write_text(json.dumps(observation, indent=1, sort_keys=True))
        return observation

    def feedback_count(self):
        return self.psql(f"SELECT count(*) FROM feedback WHERE message = '{FEEDBACK}'", "identity")

    def archived_record(self, generation, seq, kind, fields):
        defined = self.psql(
            f"SELECT first FROM segment WHERE first <= {seq} AND last >= {seq} ORDER BY first DESC LIMIT 1")
        first = defined.stdout.strip()
        need(defined.returncode == 0 and first.isdigit(), f"no segment contains {kind} at {seq}: {defined.stderr}")
        key = f"r/{BUCKET}/{generation}/{int(first):020d}"
        object_ = self.m.records_mc(self.stack_env, "cat", key, check=False)
        need(object_.returncode == 0, f"reading the archive segment for {kind} at {seq} failed: {object_.stderr}")
        records = map(json.loads, object_.stdout.splitlines()[:-1])
        record = next((line for line in records if line.get("seq") == seq), None)
        verify_recovered_record(record, generation, seq, kind, SEAT, fields)
        return {"segment": key, "record": record}

    def users(self, host):
        m = self.m
        records, backup = HOSTS[host]
        secret = m.secrets.token_hex(24)
        policy = json.dumps({"Version": "2012-10-17", "Statement": [
            {"Effect": "Allow", "Action": ["s3:ListBucket"], "Resource": [f"arn:aws:s3:::{BUCKET}"]},
            {"Effect": "Allow", "Action": ["s3:GetObject", "s3:PutObject", "s3:PutObjectRetention", "s3:GetObjectRetention"],
             "Resource": [f"arn:aws:s3:::{BUCKET}/*"]}]})
        root = next(line.split("=", 1)[1] for line in (m.RIG / "s3" / "secrets" / "minio.env").read_text().splitlines() if line.startswith("MINIO_ROOT_PASSWORD="))
        m.run(["docker", "run", "--rm", "--network", m.NETWORK, "-e", f"MC_HOST_r=http://fbx:{root}@minio:9000", "-e", "MC_CONFIG_DIR=/tmp/mc",
               "--entrypoint", "sh", f"fbx-minio:{m.TAG}", "-c",
               f"printf '%s' '{policy}' > /tmp/p.json && mc admin policy create r {BUCKET} /tmp/p.json >/dev/null "
               f"&& mc admin user add r {records} {secret} >/dev/null && mc admin policy attach r {BUCKET} --user {records} >/dev/null"],
              env=self.stack_env)
        path = m.RIG / "hosts" / host / "s3.env"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"AWS_SECRET_ACCESS_KEY={secret}\n")
        os.chmod(path, 0o600)
        m.backup_user(self.stack_env, host)
        return records, backup

    def port(self, inner):
        answer = self.dc("port", "exchange", str(inner), check=False, timeout=120)
        out = answer.stdout.strip()
        found = re.fullmatch(r"127\.0\.0\.1:(\d+)", out)
        need(answer.returncode == 0 and found, f"{self.project} exchange:{inner} is not published on 127.0.0.1: {out!r} {answer.stderr[-200:]}")
        return int(found.group(1))

    def public(self, path="/v1/markets"):
        import fbx_request
        base = f"http://127.0.0.1:{self.port(8081)}"
        try:
            return fbx_request.call(base, "GET", path, timeout=2)
        except (OSError, ValueError, http.client.HTTPException):
            return 0, None

    def markets(self):
        return self.public()

    def internal(self, listener, method, path, body=None):
        t = self.work / "tls"
        cert, port = {"custody": ("client", 9443), "operator": ("operator", 9444)}[listener]
        context = ssl.create_default_context(cafile=str(t / "ca.pem"))
        context.load_cert_chain(str(t / f"{cert}.pem"), str(t / f"{cert}.key"))
        connection = http.client.HTTPSConnection("127.0.0.1", self.port(port), context=context, timeout=10)
        try:
            if body is None:
                connection.request(method, path)
            else:
                connection.request(method, path, json.dumps(body), {"Content-Type": "application/json"})
            answer = connection.getresponse()
            raw = answer.read()
            try:
                return answer.status, json.loads(raw)
            except ValueError:
                return answer.status, raw.decode(errors="replace")
        finally:
            connection.close()

    def custody(self, path):
        return self.internal("custody", "GET", path)

    def listener_probes(self, evidence, recovering):
        answers = {
            "public": self.markets(),
            "custody": self.custody(f"/internal/v1/withdrawals?rail={RAILS[0]}"),
            "operator": self.internal("operator", "HEAD", "/operator/v1/identity"),
        }
        (self.work / "evidence" / evidence).write_text(json.dumps(answers, indent=1, sort_keys=True))
        verify_listener_probes(answers, recovering)
        return answers

    def pause_lines(self, after):
        records = self.psql(f"""SELECT line FROM journal WHERE seq > {after} AND line LIKE '%"kind":"rail_paused"%' ORDER BY seq""")
        need(records.returncode == 0, f"reading the journal's pause records failed: {records.stderr}")
        return records.stdout.splitlines()

    def until(self, status, code=None, seconds=300):
        deadline = time.monotonic() + seconds
        last = None
        while time.monotonic() < deadline:
            try:
                last = self.markets()
            except Refused:
                last = None
            if last and last[0] == status and (code is None or (isinstance(last[1], dict) and last[1].get("code") == code)):
                return last
            if last and last[0] == 200 and status == 503:
                verify_recovering(*last)
            time.sleep(1)
        raise Refused(f"the exchange did not answer {status} {code or ''} within {seconds} s: {last}")

    def tool(self, *args, check=False, stdin=None):
        env = {**self.stack_env, "SSH_AUTH_SOCK": str(self.work / "agent.sock")}
        return self.m.run([str(self.binary), *args], env=env, check=check, timeout=300, stdin=stdin)

    def tls(self):
        t = self.work / "tls"
        return ["--ca", str(t / "ca.pem"), "--cert", str(t / "operator.pem"), "--key", str(t / "operator.key")]

    def server(self):
        return f"https://127.0.0.1:{self.port(9444)}"

    def last6(self, request):
        shown = self.tool("sign", str(request), "--pin", str(self.pin), "--public-key", str(self.work / "keys" / "op0.pub"), "--dry-run")
        found = re.search(r"signing hash: ([0-9a-f]{64})", shown.stdout)
        need(shown.returncode == 0 and found, f"the tool did not show a signing hash: {shown.stdout} {shown.stderr}")
        return found.group(1)[-6:]

    def pause(self, rail):
        r = self.tool("pause", "--rail", rail, "--pin", str(self.pin), "--public-key", str(self.work / "keys" / "op1.pub"), "--server", self.server(), *self.tls())
        need(r.returncode == 0, f"pausing {rail} with one key failed: {r.stdout} {r.stderr}")
        return r.stdout

    def resume(self, rail, name):
        request = self.work / f"{name}.json"
        for args in (("draft", "rail_resumed", "--pin", str(self.pin), "--set", f"rail={rail}", "--out", str(request)), ("show", str(request))):
            r = self.tool(*args)
            need(r.returncode == 0, f"fbx-operator {args[0]} failed: {r.stdout} {r.stderr}")
        for n in (0, 1):
            r = self.tool("sign", str(request), "--pin", str(self.pin), "--public-key", str(self.work / "keys" / f"op{n}.pub"), "--yes-i-read-it", self.last6(request))
            need(r.returncode == 0, f"signing with key {n} failed: {r.stdout} {r.stderr}")
        r = self.tool("submit", str(request), "--pin", str(self.pin), "--server", self.server(), *self.tls())
        return r.returncode, r.stdout + r.stderr

    def hold_audit(self):
        fifo = self.work / "audit"
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            try:
                self.hold = os.open(fifo, os.O_WRONLY | os.O_NONBLOCK)
                return
            except OSError:
                time.sleep(0.5)
        raise Refused("the exchange never waited at its audit hook")

    def release_audit(self):
        need(self.hold is not None, "the audit hook is not held")
        os.close(self.hold)
        self.hold = None

    def walk_lines(self):
        logs = self.dc("logs", "--no-color", "--timestamps", "exchange", check=False).stdout
        return logs, re.findall(r"^.*archive walk: \d+ checked.*done in \d+ ms.*$", logs, re.M)

    def walked(self, since):
        deadline = time.monotonic() + 300
        while time.monotonic() < deadline:
            logs, found = self.walk_lines()
            if len(found) > since:
                return len(found), logs
            time.sleep(2)
        raise Refused("the exchange's startup audit did not finish")

    def start(self, first=False, held=False):
        self.held = held
        self.dc("up", "-d", "--no-build", *([] if first else ["--no-deps"]), "front", "exchange", timeout=1800)

    def stop(self):
        self.dc("stop", "-t", "60", "front", "exchange", timeout=300)

    def build_tool(self):
        built = self.m.run(["cargo", "build", "-p", "fbx-operator", "--locked", "-j", "8"], timeout=3600, check=False)
        need(built.returncode == 0, f"cargo build -p fbx-operator failed: {built.stderr[-1500:]}")
        target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")
        self.binary = target / "debug" / "fbx-operator"
        need(self.binary.is_file(), f"{self.binary} was not built")

    def agent_start(self):
        socket_path = self.work / "agent.sock"
        self.agent = subprocess.Popen(["ssh-agent", "-D", "-a", str(socket_path)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + 10
        while not socket_path.exists() and time.monotonic() < deadline:
            time.sleep(0.1)
        need(socket_path.exists(), "ssh-agent made no socket")
        for n in (0, 1):
            added = subprocess.run(["ssh-add", str(self.work / "keys" / f"op{n}")], env={**os.environ, "SSH_AUTH_SOCK": str(socket_path)},
                                   capture_output=True, text=True, timeout=60)
            need(added.returncode == 0, f"ssh-add failed: {added.stderr}")

    def agent_stop(self):
        if self.agent is not None:
            os.kill(self.agent.pid, signal.SIGTERM)
            self.agent.wait(timeout=30)
            self.agent = None

    def logs(self, name, service="exchange"):
        logs = self.dc("logs", "--no-color", "--timestamps", service, check=False, timeout=300)
        (self.work / "evidence" / name).write_text(logs.stdout + logs.stderr)


def last_json(text):
    lines = [line for line in text.strip().splitlines() if line.startswith("{")]
    try:
        return json.loads(lines[-1]) if lines else {}
    except ValueError:
        return {}


def drill(m):
    d = Drill(m)
    d.work.mkdir(mode=0o700)
    for name in ("keys", "tls", "evidence", "primary", "restored", "invites"):
        (d.work / name).mkdir(mode=0o700)
    (d.work / "invites" / "invites").touch()
    from page_e2e import custody_certificates
    d.spki = custody_certificates(d.work / "tls")
    for n, secret in enumerate(VECTOR_OPERATORS):
        private, public = openssh_key(secret, f"fbx-rig-operator-{n}")
        (d.work / "keys" / f"op{n}").write_text(private)
        os.chmod(d.work / "keys" / f"op{n}", 0o600)
        (d.work / "keys" / f"op{n}.pub").write_text(public)
    os.mkfifo(d.work / "audit", 0o600)
    secrets_dir = d.work / "primary" / "secrets"
    shutil.copytree(m.RIG / "s3" / "secrets", secrets_dir)
    d.stack_env = d.env("rails-primary", secrets_dir)
    state = m.load()
    ctx = {}
    copy = d.work / "evidence" / "rails-journal.json"
    command = [sys.executable, "-I", str(HERE / "retime_vector.py"), "--start", m.utc(m.now()).replace("Z", "000Z"),
               "--loaded", str(LINES), "--out", str(copy)]
    made = m.run(command, check=False, timeout=600)
    (d.work / "evidence" / "rails-journal.txt").write_text(" ".join(command) + "\n" + made.stdout + made.stderr)
    need(made.returncode == 0, f"the drill could not make its re-timed journal: {made.stdout[-300:]} {made.stderr[-600:]}")
    d.lines = journal_lines(copy)

    def stack():
        d.build_tool()
        d.agent_start()
        records, backup = d.users("rails-primary")
        d.dc("up", "-d", "--wait", "postgres", timeout=1800)
        stanza = m.run([str(m.DEPLOY / "database-backup.sh"), "stanza"], env={**d.stack_env, "FBX_POSTGRES_CONTAINER": f"{d.primary}-postgres-1"},
                       check=False, timeout=3600)
        (d.work / "evidence" / "stanza-create.txt").write_text(stanza.stdout + stanza.stderr)
        need(stanza.returncode == 0, f"the rails primary's pgBackRest stanza was not created: {stanza.stdout[-300:]} {stanza.stderr[-300:]}")
        d.dc("run", "--rm", "install", timeout=1800)
        d.dc("run", "--rm", "kratos-migrate", timeout=1800)
        loaded = d.dc("exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", "journal", stdin=journal_sql(d.lines), check=False)
        need(loaded.returncode == 0, f"the mainnet journal did not load: {loaded.stderr[-800:]}")
        probe_rc, probe_out = d.exchange_sh(WRITE_PROBE)
        verify_writable(probe_rc, probe_out)
        marked = d.exchange("restore", "mark")
        need(marked.returncode == 0, f"the custody write drill could not mark the data volume: {marked.stderr}")
        d.start(first=True)
        return {"journal_records": LINES, "bucket": BUCKET, "records_user": records, "backup_user": backup, "write_probe": probe_out.strip()[-120:]}

    def authorize_refused():
        d.until(503, "recovering")
        present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{MARKER_FILE}")
        verify_marker(present_rc, True)
        need(not d.pause_lines(0), "the authorize probe requires a journal with running rails")
        status, response = d.internal("custody", "POST", "/internal/v1/authorize", authorize_body(d.lines, 1))
        evidence = {"method": "POST", "path": "/internal/v1/authorize", "status": status, "body": response}
        (d.work / "evidence" / "authorize-while-recovering.json").write_text(json.dumps(evidence, indent=1, sort_keys=True))
        verify_custody_refused(status, response)
        return evidence

    def wal_archiving():
        switched, _ = m.switch_and_archive(lambda sql: d.psql(sql, "postgres").stdout.strip())
        row = d.psql("SELECT failed_count, coalesce(last_failed_wal, ''), coalesce(last_archived_wal, '') FROM pg_stat_archiver", "postgres")
        fields = row.stdout.strip().split("|")
        need(row.returncode == 0 and len(fields) == 3 and fields[0].isdigit(), f"pg_stat_archiver could not be read: {row.stdout!r} {row.stderr}")
        failed, last_failed, archived = int(fields[0]), fields[1], fields[2]
        verify_archiving(failed, last_failed, switched, archived)
        return d.evidence("wal-archiving.json", {"switched": switched, "last_archived_wal": archived,
                                                 "failed_count": failed, "last_failed_wal": last_failed})

    def pause_before_backup():
        identity = d.tool("identity", "--server", d.server(), *d.tls(), "--out", str(d.pin))
        need(identity.returncode == 0, f"the operator tool could not read the primary's pin: {identity.stdout} {identity.stderr}")
        shutil.copy(d.pin, d.work / "evidence" / "journal.pin")
        for rail in RAILS:
            d.pause(rail)
        verify_open(d.until(200)[0])
        user, error = m.pil.enrolled_user(d.identity_stack(), "rails-seat")
        need(error is None, f"could not prepare the enrolled rails seat: {error}")
        identity = user["identity"]
        need(re.fullmatch(r"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}", identity), "the rails seat has no Kratos identity")
        seated = d.psql(
            f"INSERT INTO account (identity, account, state) VALUES ('{identity}', decode('{SEAT}', 'hex'), 'open')",
            "identity")
        need(seated.returncode == 0, f"the rig could not link its Kratos identity to the enrolled journal seat: {seated.stderr}")
        ctx["user"] = user
        ctx["primary_catch_up_seconds"] = primary_caught_up(m, lambda: d.public("/v1/status"), m.LONG_WAIT_SECONDS)
        d.stop()
        archived = d.psql("SELECT count(*) FROM segment")
        need(archived.returncode == 0 and archived.stdout.strip().isdigit() and int(archived.stdout) > 0,
             f"the drill's exchange archived no segment before the backup: {archived.stdout!r} {archived.stderr}")
        ctx["prebackup_pauses"] = verify_paused_records(d.pause_lines(0), after=LINES)
        return {"prebackup_pauses": [r["seq"] for r in ctx["prebackup_pauses"]], "segments_before_the_backup": int(archived.stdout),
                "primary_catch_up_seconds": ctx["primary_catch_up_seconds"],
                "primary_catch_up": "outside the recovery time; grows with the age of the vector's launch record"}

    def backup():
        head = d.psql("SELECT max(seq) FROM journal").stdout.strip()
        need(head.isdigit(), f"the drill's journal has no head before the backup: {head!r}")
        ctx["backup_head"] = int(head)
        r = m.run([str(m.DEPLOY / "database-backup.sh"), "full"], env={**d.stack_env, "FBX_POSTGRES_CONTAINER": f"{d.primary}-postgres-1"}, check=False, timeout=3600)
        (d.work / "evidence" / "backup-full.txt").write_text(r.stdout + r.stderr)
        verify_backed_up(r.returncode, r.stdout + r.stderr)
        sealed = m.run([str(m.DEPLOY / "recovery" / "seal-secrets.sh"), str(secrets_dir), str(m.RIG / "owner" / "recipients"), m.BACKUP_BUCKET],
                       env=m.seal_env(d.stack_env, state, "rails-primary"))
        found = re.search(r"^sealed s3://\S+?/(secrets/\S+\.tar\.age) ", sealed.stdout, re.M)
        need(found, f"the drill's secrets were not sealed: {sealed.stdout[-300:]}")
        ctx["seal"] = found.group(1)
        return {"backup": (r.stdout + r.stderr).strip()[-200:], "seal": sealed.stdout.strip(), "backup_head": ctx["backup_head"]}

    def ran():
        d.start()
        d.until(200)
        time.sleep(30)
        status, body = d.custody("/internal/v1/withdrawals?rail=BTC/bitcoin")
        need(status == 200, f"the custody listener did not serve the drill's exchange before the disaster: {status} {body}")
        d.stop()
        head = d.psql("SELECT max(seq) FROM journal").stdout.strip()
        segments = d.psql("SELECT max(last) FROM segment").stdout.strip()
        journal_head = int(head) if head.isdigit() else None
        verify_archive_ahead_of_backup(ctx["backup_head"], journal_head)
        return {"backup_head": ctx["backup_head"], "journal_head": journal_head, "last_archived": segments}

    def disaster():
        d.logs(f"exchange-{d.primary}-before-disaster.log")
        d.logs(f"postgres-{d.primary}-before-disaster.log", "postgres")
        ctx["disaster_at"] = m.now()
        d.dc("kill", timeout=300)
        d.dc("down", "-v", "--remove-orphans", timeout=600)
        shutil.rmtree(secrets_dir)
        left = m.run(["docker", "volume", "ls", "-q", "--filter", f"label=com.docker.compose.project={d.primary}"]).stdout.split()
        verify_lost(left, secrets_dir.exists())
        return {"disaster_at": m.utc(ctx["disaster_at"]), "volumes_left": left, "secrets_left": secrets_dir.exists()}

    def fence():
        records, backup = HOSTS["rails-primary"]
        m.records_mc(d.stack_env, "admin", "user", "disable", "r", records)
        m.dbbackup_mc(d.stack_env, f"mc --insecure admin user disable b {backup} >/dev/null")
        info = m.records_mc(d.stack_env, "admin", "user", "info", "r", records).stdout
        backup_info = m.dbbackup_mc(d.stack_env, f"mc --insecure admin user info b {backup}").stdout
        (d.work / "evidence" / "R1-fenced-users.txt").write_text(info + "\n" + backup_info)
        m.verify_r1(info)
        m.verify_r1(backup_info)
        return {"records_user": records, "backup_user": backup}

    def unseal():
        restored_secrets = d.work / "restored" / "secrets"
        d.stack_env = d.env("rails-restored", restored_secrets)
        d.project = d.restored
        records, backup = d.users("rails-restored")
        r = m.run([str(m.DEPLOY / "recovery" / "unseal-secrets.sh"), m.BACKUP_BUCKET, ctx["seal"], str(m.RIG / "owner" / "identity"), str(restored_secrets)],
                  env=m.seal_env(d.stack_env, state, "rails-restored"), check=False)
        m.verify_r4(r.returncode, r.stdout, (restored_secrets / "master_key").exists())
        return {"out": r.stdout.strip()[-300:], "records_user": records, "backup_user": backup}

    def restore_database():
        r = m.run([str(m.DEPLOY / "recovery" / "restore-database.sh"), "newest"], env={**d.stack_env, "FBX_COMPOSE": d.compose_text(d.restored)},
                  check=False, timeout=7200)
        (d.work / "evidence" / "R4-restore-database.txt").write_text(r.stdout + r.stderr)
        m.verify_r5(r.returncode, r.stdout + r.stderr)
        return {"out": (r.stdout + r.stderr).strip()[-300:]}

    def restore_marked():
        present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{MARKER_FILE}")
        verify_marker(present_rc, True)
        return {"marker": MARKER_FILE, "written_by": "restore-database.sh (restore mark), before pgBackRest and before R6"}

    def postgres_up():
        d.dc("up", "-d", "--wait", "postgres", timeout=1800)
        deadline = m.now() + 600
        while m.now() < deadline:
            r = d.psql("SELECT pg_is_in_recovery()", "postgres")
            if r.stdout.strip() == "f":
                break
            time.sleep(2)
        held = d.psql("SELECT max(seq) FROM journal")
        m.verify_r6(r.stdout.strip(), held.returncode, held.stdout.strip())
        ctx["cut"] = int(held.stdout.strip())
        restored_pauses = verify_paused_records(d.pause_lines(0), after=LINES)
        need(restored_pauses == ctx["prebackup_pauses"], "the restored database does not hold the pre-backup pauses")
        return {"in_recovery": r.stdout.strip(), "journal_head": held.stdout.strip(),
                "restored_prebackup_pauses": [pause["seq"] for pause in restored_pauses]}

    def catch_up():
        d.dc("run", "--rm", "install", timeout=1800)
        check = d.exchange("restore", "check")
        need(check.returncode in (0, 3), f"R6: the first check returned {check.returncode}: {check.stdout[-300:]} {check.stderr[-300:]}")
        caught = d.exchange("restore", "catch-up", timeout=7200)
        again = d.exchange("restore", "check")
        after, level = last_json(caught.stdout), last_json(again.stdout)
        ctx["h_archive"] = level.get("head") if again.returncode == 0 and level.get("state") == "level" else None
        (d.work / "evidence" / "R6-catch-up.txt").write_text(check.stdout + caught.stdout + caught.stderr + again.stdout)
        appended = len(after.get("added") or [])
        verify_catch_up(caught.returncode, after.get("head"), ctx["h_archive"], appended)
        return {"check_rc": check.returncode, "database_cut": ctx["cut"], "appended_segments": appended, "h_archive": ctx["h_archive"]}

    def verify():
        r = d.exchange("restore", "verify")
        (d.work / "evidence" / "R7-restore.json").write_text(r.stdout + r.stderr)
        result = last_json(r.stdout)
        m.verify_r2(r.returncode, result, ctx["h_archive"])
        return result

    def suspend():
        r = d.exchange("restore", "suspend-keys", timeout=600)
        said = last_json(r.stdout) if r.returncode == 0 else {}
        ended = d.psql("TRUNCATE sessions CASCADE; SELECT count(*) FROM sessions", "kratos")
        sessions = ended.stdout.strip().splitlines()[-1] if ended.stdout.strip() else None
        m.verify_r7b(r.returncode, said, ended.returncode, sessions)
        planted = d.psql(
            "INSERT INTO feedback (received_at, view, agent, message, may_reply) "
            f"VALUES (now() - interval '91 days', 'account', 'recovery rig', '{FEEDBACK}', false) "
            "RETURNING id", "identity")
        need(planted.returncode == 0 and planted.stdout.splitlines()[0].isdigit(),
             f"the rig could not plant old feedback: {planted.stderr}")
        return {"suspend": said, "sessions_left": sessions, "feedback_id": int(planted.stdout.splitlines()[0])}

    def refused():
        d.start(first=True)
        d.until(503, "recovering", 600)
        identity = d.work / "restored-journal.pin"
        result = d.tool("identity", "--server", d.server(), *d.tls(), "--out", str(identity))
        need(result.returncode == 0, f"the operator listener did not answer identity while routes were closed: {result.stdout} {result.stderr}")
        need(json.loads(identity.read_text()) == json.loads(d.pin.read_text()), "the restored journal's pin differs from the primary's")
        shutil.copy(identity, d.work / "evidence" / identity.name)
        answers = d.listener_probes("listeners-while-recovering.json", recovering=True)
        live = {"public": d.public("/v1/live"), "custody": d.custody("/v1/live"),
                "operator": d.internal("operator", "GET", "/v1/live")}
        for observation in live.values():
            verify_live_recovering(*observation)
        verify_recovering(*d.public("/v1/status"))
        operator_status = d.internal("operator", "GET", "/v1/status")
        verify_recovering(*operator_status)
        return {"listeners": answers, "live": live, "operator_status": operator_status}

    def feedback_retained():
        deadline = time.monotonic() + 5
        while True:
            row = d.feedback_count()
            verify_feedback_count(row.returncode, row.stdout, 1)
            if time.monotonic() >= deadline:
                break
            time.sleep(0.25)
        verify_recovering(*d.markets())
        return d.evidence("feedback-while-recovering.json", {"at": m.now(), "rows": int(row.stdout)})

    def feedback_expired():
        deadline = time.monotonic() + 5
        while True:
            row = d.feedback_count()
            if row.returncode != 0 or row.stdout.strip() == "0" or time.monotonic() >= deadline:
                break
            time.sleep(0.25)
        verify_feedback_count(row.returncode, row.stdout, 0)
        return d.evidence("feedback-after-opening.json", {"at": m.now(), "rows": int(row.stdout)})

    def paused():
        shown = []
        t = m.now()
        for rail in RAILS:
            verify_recovering(*d.markets())
            shown.append(d.pause(rail).strip()[-200:])
            if rail != RAILS[-1]:
                present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{MARKER_FILE}")
                verify_marker(present_rc, True)
        verify_open(d.until(200)[0])
        opened = m.now()
        after = int(ctx["h_archive"].split(":")[1])
        pauses = verify_paused_records(d.pause_lines(after), after)
        present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{MARKER_FILE}")
        verify_marker(present_rc, False)
        ctx["markets"] = {"markets_opened_at": opened, "markets_rto_seconds": round(opened - ctx["disaster_at"], 3),
                          "pause_seconds": round(opened - t, 1)}
        return {"fresh_pauses": [pause["seq"] for pause in pauses], "operator_answers": shown,
                "disaster_at": ctx["disaster_at"], **ctx["markets"]}

    def listeners_served():
        return d.listener_probes("listeners-after-fresh-pauses.json", recovering=False)

    def early():
        d.pause(RAILS[0])
        d.stop()
        d.start(held=True)
        d.hold_audit()
        verify_open(d.until(200)[0])
        rc, text = d.resume(RAILS[0], "resume-early")
        verify_early_refusal(rc, text)
        (d.work / "evidence" / "early-resume.txt").write_text(text)
        d.release_audit()
        return {"refused": text.strip()[-200:], "image": "test-util (FBX_TEST_PAUSE=archive_walk) for this step and the next"}

    def walk():
        t = m.start()
        walked = d.exchange("check-records")
        (d.work / "evidence" / "R12-check-records.txt").write_text(walked.stdout + walked.stderr)
        end = m.verify_full_walk(walked.returncode, walked.stdout)
        return {"full_walk_end": end, "seconds": round(m.now() - t, 1)}

    def accepted():
        count, _ = d.walked(0)
        resumes = {}
        for index, rail in enumerate(RAILS):
            rc, text = d.resume(rail, f"resume-{index}")
            verify_resume_accepted(rc, text)
            (d.work / "evidence" / f"resume-accepted-{index}.txt").write_text(text)
            resumes[rail] = text.strip()[-200:]
        return {"accepted": resumes, "audits": count}

    def first_order():
        stack = d.identity_stack()
        client, status, who = m.signed_in(stack, ctx["user"])
        need(status == 200 and isinstance(who, dict)
             and who.get("authenticator_assurance_level") == "aal2"
             and who.get("identity", {}).get("id") == ctx["user"]["identity"],
             f"the recovered seat could not sign in with password and TOTP: {status}")
        status, session = m.pil.v1(stack, client, "GET", "/v1/session")
        need(status == 200 and isinstance(session, dict) and session.get("account") == SEAT and session.get("csrf"),
             f"the recovered session could not place an order for the enrolled seat: {status}")
        status, markets = d.markets()
        gen, after, _ = ctx["h_archive"].split(":")
        need(status == 200 and markets.get("generation") == gen and markets.get("mode") == "mainnet"
             and markets.get("reference"), "the recovered pilot-rules book has no reference price")
        request = {"client_id": ORDER_CLIENT_ID, "side": "buy",
                   "price": int(Decimal(markets["reference"]["price"]) * 100), "lots": 1, "tif": "gtc"}
        order_client = m.pil.k.Client(stack.base, client.jar)
        seq, status, answer, waited = recovered_order(m, lambda: order_client.call(
            "POST", "/v1/orders", request, extra={"Origin": m.pil.ORIGIN, "X-CSRF-Token": session["csrf"]}),
            gen, int(after), m.RESUMING_SECONDS)
        at = m.now()
        proof = d.archived_record(gen, seq, "order_accepted", request)
        ctx["order_accepted_at"] = at
        ctx["order_resuming_wait_seconds"] = waited
        return d.evidence("first-accepted-order.json", {"at": at, "status": status, "body": answer,
                                                         "resuming_wait_seconds": waited, **proof})

    def first_custody():
        lease_status, lease = d.internal("custody", "POST", "/internal/v1/lease", {"holder": CUSTODY_HOLDER})
        need(lease_status == 200 and isinstance(lease, dict) and type(lease.get("token")) is int,
             f"the recovered custody listener did not grant the rig a lease: {lease_status} {lease}")
        token = lease["token"]
        request = authorize_body(d.lines, token)
        status, answer = d.internal("custody", "POST", "/internal/v1/authorize", request)
        at = m.now()
        gen, after, _ = ctx["h_archive"].split(":")
        seq = verify_recovered_authorize(status, answer, gen, int(after), token)
        proof = d.archived_record(gen, seq, "attempt_authorized",
                                  {**{k: v for k, v in request.items() if k not in ("holder", "token")}, "fence": token})
        ctx["custody_accepted_at"] = at
        return d.evidence("first-accepted-custody.json", {"at": at, "status": status, "body": answer, **proof})

    def measure():
        times = recovery_times(ctx["disaster_at"], ctx.get("order_accepted_at"), ctx.get("custody_accepted_at"))
        state["rails_rto"] = {"workload": "pilot-rules journal with rails paused before backup", **ctx["markets"], **times,
                              "order_resuming_wait_seconds": ctx["order_resuming_wait_seconds"],
                              "ready": "when the first order is accepted; markets answer 200 earlier"}
        m.save(state)
        return d.evidence("recovery-times.json", state["rails_rto"])

    def breach():
        d.logs("held-exchange.log")
        d.stop()
        first = d.psql("SELECT min(first) FROM segment").stdout.strip()
        need(first.isdigit(), f"the journal holds no archived segment: {first!r}")
        generation = d.psql("SELECT encode(generation, 'hex') FROM segment ORDER BY first LIMIT 1").stdout.strip()
        key = f"r/{BUCKET}/{generation}/{int(first):020d}"
        original = m.records_mc(d.stack_env, "cat", key).stdout
        _, rest = original.split("\n", 1)
        m.records_mc(d.stack_env, "pipe", key, stdin='{"corrupt":true}\n' + rest)
        fault = d.psql(f"REVOKE EXECUTE ON FUNCTION {NOTE_WALK} FROM fbx_writer")
        need(fault.returncode == 0, f"the harness could not remove the writer's right to record the walk: {fault.stderr}")
        d.start()
        deadline = time.monotonic() + 300
        while time.monotonic() < deadline:
            present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{BREACH_FILE}")
            if present_rc == 0:
                break
            time.sleep(2)
        d.stop()
        present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{BREACH_FILE}")
        latched = d.psql("SELECT count(*) FROM archive_walk WHERE breach IS NOT NULL").stdout.strip()
        verify_breach_unrecorded(present_rc, latched)
        d.logs("breach-start.log")
        ctx["segment"], ctx["original"] = key, original
        return {"segment": key, "database_latches": latched}

    def honoured():
        key, original = ctx["segment"], ctx["original"]
        m.records_mc(d.stack_env, "pipe", key, stdin=original)
        granted = d.psql(f"GRANT EXECUTE ON FUNCTION {NOTE_WALK} TO fbx_writer")
        need(granted.returncode == 0, f"the harness could not give the writer its right back: {granted.stderr}")
        before = d.walk_lines()[1]
        d.start()
        count, logs = d.walked(len(before))
        (d.work / "evidence" / "honoured-restart.log").write_text(logs)
        need("archive breach marker" in logs, "the restarted exchange did not say it found the breach marker")
        rc, text = d.resume(RAILS[0], "resume-marked")
        verify_marker_refusal(rc, text)
        return {"clean_audits": count, "refused": text.strip()[-200:]}

    def removed():
        d.stop()
        rc, out = d.exchange_sh(REMOVE_BREACH)
        need(rc == 0, f"the documented removal step failed: {rc} {out[-300:]}")
        present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{BREACH_FILE}")
        need(present_rc != 0, "the breach marker is still there after the removal step")
        before = d.walk_lines()[1]
        d.start()
        count, logs = d.walked(len(before))
        (d.work / "evidence" / "removed-restart.log").write_text(logs)
        rc, text = d.resume(RAILS[0], "resume-cleared")
        verify_resume_accepted(rc, text)
        return {"clean_audits": count, "accepted": text.strip()[-200:]}

    steps = {"rails.stack": stack, "rails.authorize_refused_while_running": authorize_refused, "rails.wal_archiving": wal_archiving,
             "rails.pause_before_backup": pause_before_backup, "rails.backup": backup, "rails.ran_past_the_backup": ran, "rails.disaster": disaster, "rails.R1_fence": fence,
             "rails.R3_unseal": unseal, "rails.R4_restore_database": restore_database, "rails.R4_recovery_marked": restore_marked,
             "rails.R5_postgres": postgres_up, "rails.R6_catch_up": catch_up, "rails.R7_verify": verify, "rails.R8_suspend_keys": suspend,
             "rails.listeners_refused_with_prebackup_pauses": refused, "rails.pause_by_tool_then_serve": paused,
             "rails.listeners_served_after_fresh_pauses": listeners_served,
             "rails.feedback_retained": feedback_retained, "rails.feedback_expired": feedback_expired,
             "rails.early_resume_refused": early, "rails.R12_full_walk": walk, "rails.two_key_resume_accepted": accepted,
             "rails.first_order_accepted": first_order, "rails.first_custody_accepted": first_custody,
             "rails.recovery_times": measure,
             "rails.breach_marker_written_database_write_fails": breach, "rails.marker_honoured_after_clean_audit": honoured,
             "rails.removal_then_resume_accepted": removed}
    try:
        m.restore_steps([(name, steps[name]) for name, _ in ORDER])
    finally:
        d.agent_stop()
        if d.hold is not None:
            os.close(d.hold)
            d.hold = None
        for project in (d.primary, d.restored):
            d.project = project
            logs = d.dc("logs", "--no-color", "--timestamps", "exchange", check=False, timeout=300)
            (d.work / "evidence" / f"exchange-{project}.log").write_text(logs.stdout + logs.stderr)
            logs = d.dc("logs", "--no-color", "--timestamps", "postgres", check=False, timeout=300)
            (d.work / "evidence" / f"postgres-{project}.log").write_text(logs.stdout + logs.stderr)
            d.dc("down", "-v", "--remove-orphans", check=False, timeout=600)
