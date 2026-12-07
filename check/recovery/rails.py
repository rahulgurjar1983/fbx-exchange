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
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(ROOT / "check"))

VECTOR_OPERATORS = ("14fccbaaa7255c078b5b5e2f9a5ec60c07203b626d43ca0f45b981142b9b00d8",
                    "490f5dbe7691ae36109623d12506fbbd4582b1603ac948d012cd15dbac16104d")
RAILS = ("BTC/bitcoin", "ETH/ethereum", "USDT/ethereum")
LINES = 28
EARLY = "the rail stays paused until this exchange finishes checking the archive from the beginning"
MARKED = "the rail stays paused because the exchange has an archive breach marker"
MARKER_FILE = "recovery-pending"
BREACH_FILE = "archive-breach"
REMOVE_BREACH = "rm -- /var/lib/fbx/archive-breach && sync -f /var/lib/fbx"
WRITE_PROBE = "touch /var/lib/fbx/probe && rm -- /var/lib/fbx/probe"
NOTE_WALK = "public.fbx_note_walk(bigint, bigint, bytea, bigint, bytea, text)"


class Refused(Exception):
    pass


def need(ok, why):
    if not ok:
        raise Refused(why)


def verify_recovering(status, body):
    need(status == 503 and isinstance(body, dict) and body.get("code") == "recovering" and body.get("outcome") == "not_applied",
         f"the restored exchange did not answer the typed 503 recovering while a rail ran: {status} {body}")


def verify_open(status):
    need(status == 200, f"the exchange did not serve after every rail was paused: {status}")


def verify_paused_records(lines):
    kinds = [json.loads(line) for line in lines]
    need(len(kinds) == len(RAILS) and sorted(k["body"].get("rail") for k in kinds) == sorted(RAILS)
         and all(k["kind"] == "rail_paused" and k["body"].get("cause") == "operator" and len(k["body"].get("operators", [])) == 1 for k in kinds),
         f"the journal does not hold one one-key operator pause for each rail: {lines}")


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


def journal_sql():
    document = json.loads((ROOT / "crates" / "fbx-journal" / "tests" / "record_lines_mainnet.json").read_text())
    lines = [item["line"] for item in document["journals"][0]["lines"][:LINES]]
    return "".join(["\\set ON_ERROR_STOP on\n", "SELECT fbx_acquire('rails-drill', 10000) AS epoch \\gset\n",
                    "SELECT fbx_append(:epoch, ARRAY[", ",".join(f"$fbx${line}$fbx$" for line in lines), "]);\n",
                    "SELECT fbx_release(:epoch);\n"])


class Drill:
    def __init__(self, m):
        self.m = m
        self.project = f"{m.TAG}m"
        self.work = m.RIG / "rails"
        self.hold = None
        self.agent = None
        self.pin = self.work / "journal.pin"

    def env(self, spki):
        m = self.m
        env = {k: v for k, v in os.environ.items() if not k.startswith(("FBX_", "AWS_", "PGBACKREST_"))}
        env.update({"FBX_SECRETS": str(self.work / "secrets"), "FBX_ENVIRONMENT": "certification", "FBX_RETENTION_DAYS": "1",
                    "FBX_ARCHIVE_EXPIRY_DAYS": "2", "FBX_SEAL_INTERVAL_MS": "500", "FBX_UID": str(os.getuid()), "FBX_GID": str(os.getgid()),
                    "FBX_PORT": "", "FBX_MAIL_PORT": "", "FBX_TAG": m.TAG, "FBX_SMOKE_CHRONYC": str(ROOT / "check" / "fixtures" / "trusted-chronyc"),
                    "FBX_RAILS_DIR": str(self.work), "FBX_RAILS_CUSTODY_SPKI": spki["client"], "FBX_RAILS_OPERATOR_SPKI": spki["operator"],
                    "FBX_RAILS_VERIFIER_SPKI": spki["verifier"]})
        return env

    def dc(self, *args, check=True, timeout=1800, stdin=None):
        files = ["-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(ROOT / "check" / "smoke.compose.yaml"), "-f", str(HERE / "rails.compose.yaml")]
        return self.m.run(["docker", "compose", "-p", self.project, *files, *args], env=self.stack_env, check=check, timeout=timeout, stdin=stdin)

    def exchange_sh(self, script):
        r = self.dc("run", "--rm", "--no-deps", "-T", "--entrypoint", "/bin/sh", "exchange", "-ec", script, check=False, timeout=300)
        return r.returncode, r.stdout + r.stderr

    def psql(self, statement, database="journal"):
        return self.dc("exec", "-T", "postgres", "psql", "-X", "-At", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", database, "-c", statement, check=False, timeout=300)

    def mc(self, *args, stdin=None):
        secret = next(line.split("=", 1)[1] for line in (self.work / "secrets" / "minio.env").read_text().splitlines() if line.startswith("MINIO_ROOT_PASSWORD="))
        return self.m.run(["docker", "run", "--rm", "-i", "--network", f"{self.project}_default", "-e", "MC_CONFIG_DIR=/tmp/mc",
                           "-e", f"MC_HOST_r=http://fbx:{secret}@minio:9000", "--entrypoint", "mc", f"fbx-minio:{self.m.TAG}", *args],
                          env=self.stack_env, stdin=stdin)

    def port(self, inner):
        answer = self.dc("port", "exchange", str(inner), check=False, timeout=120)
        out = answer.stdout.strip()
        found = re.fullmatch(r"127\.0\.0\.1:(\d+)", out)
        need(answer.returncode == 0 and found, f"{self.project} exchange:{inner} is not published on 127.0.0.1: {out!r} {answer.stderr[-200:]}")
        return int(found.group(1))

    def markets(self):
        import fbx_request
        base = f"http://127.0.0.1:{self.port(8081)}"
        try:
            return fbx_request.call(base, "GET", "/v1/markets", timeout=2)
        except (OSError, ValueError, http.client.HTTPException):
            return 0, None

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
        if self.hold is not None:
            os.close(self.hold)
            self.hold = None
            return
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            try:
                fd = os.open(self.work / "audit", os.O_WRONLY | os.O_NONBLOCK)
            except OSError:
                time.sleep(0.5)
                continue
            os.close(fd)
            return
        raise Refused("the exchange never waited at its audit hook")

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

    def start(self, first=False):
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


def drill(m):
    d = Drill(m)
    d.work.mkdir(mode=0o700)
    for name in ("keys", "tls", "evidence"):
        (d.work / name).mkdir(mode=0o700)
    from page_e2e import custody_certificates
    spki = custody_certificates(d.work / "tls")
    for n, secret in enumerate(VECTOR_OPERATORS):
        private, public = openssh_key(secret, f"fbx-rig-operator-{n}")
        (d.work / "keys" / f"op{n}").write_text(private)
        os.chmod(d.work / "keys" / f"op{n}", 0o600)
        (d.work / "keys" / f"op{n}.pub").write_text(public)
    os.mkfifo(d.work / "audit", 0o600)
    m.run([str(ROOT / "deploy" / "make-secrets.sh"), str(d.work / "secrets")])
    d.stack_env = d.env(spki)
    ctx = {}

    def stack():
        d.build_tool()
        d.agent_start()
        d.dc("run", "--rm", "install", timeout=1800)
        d.dc("run", "--rm", "storage", timeout=600)
        loaded = d.dc("exec", "-T", "postgres", "psql", "-q", "-U", "postgres", "-d", "journal", stdin=journal_sql(), check=False)
        need(loaded.returncode == 0, f"the mainnet journal did not load: {loaded.stderr[-800:]}")
        d.start(first=True)
        d.until(200)
        d.stop()
        probe_rc, probe_out = d.exchange_sh(WRITE_PROBE)
        verify_writable(probe_rc, probe_out)
        return {"journal_records": LINES, "write_probe": probe_out.strip()[-120:]}

    def marked():
        for args in (("restore", "check"), ("restore", "catch-up"), ("restore", "check")):
            r = d.dc("run", "--rm", "--no-deps", "-T", "exchange", *args, check=False, timeout=600)
            need(r.returncode == 0 and '"state":"level"' in r.stdout, f"{' '.join(args)} did not end level: {r.returncode} {r.stdout[-300:]} {r.stderr[-300:]}")
        present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{MARKER_FILE}")
        verify_marker(present_rc, True)
        return {"marker": MARKER_FILE}

    def refused():
        d.start()
        got = []
        for _ in range(3):
            status, body = d.until(503, "recovering", 300)
            verify_recovering(status, body)
            got.append(body)
            time.sleep(1)
        identity = d.tool("identity", "--server", d.server(), *d.tls(), "--out", str(d.pin))
        need(identity.returncode == 0, f"the operator listener did not answer while the public routes were closed: {identity.stdout} {identity.stderr}")
        shutil.copy(d.pin, d.work / "evidence" / "journal.pin")
        return {"public_answer": got[-1], "operator_listener": "answered identity while the public routes answered recovering"}

    def paused():
        shown = []
        for rail in RAILS:
            status, body = d.markets()
            verify_recovering(status, body)
            shown.append(d.pause(rail).strip()[-200:])
            if rail != RAILS[-1]:
                present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{MARKER_FILE}")
                verify_marker(present_rc, True)
        verify_open(d.until(200)[0])
        records = d.psql("SELECT line FROM journal WHERE line LIKE '%\"kind\":\"rail_paused\"%' ORDER BY seq")
        verify_paused_records([line for line in records.stdout.splitlines() if line])
        present_rc, _ = d.exchange_sh(f"test -f /var/lib/fbx/{MARKER_FILE}")
        verify_marker(present_rc, False)
        return {"paused": shown, "served_after": "the last pause"}

    def early():
        d.stop()
        d.start()
        d.hold_audit()
        verify_open(d.until(200)[0])
        rc, text = d.resume(RAILS[0], "resume-early")
        verify_early_refusal(rc, text)
        (d.work / "evidence" / "early-resume.txt").write_text(text)
        return {"refused": text.strip()[-200:]}

    def walk():
        t = m.start()
        walked = m.run(["docker", "compose", "-p", d.project, "-f", str(ROOT / "deploy" / "compose.yaml"), "-f", str(ROOT / "check" / "smoke.compose.yaml"),
                        "-f", str(HERE / "rails.compose.yaml"), "run", "--rm", "--no-deps", "-T", "exchange", "check-records"],
                       env=d.stack_env, check=False, timeout=3600)
        (d.work / "evidence" / "R12-check-records.txt").write_text(walked.stdout + walked.stderr)
        end = m.verify_full_walk(walked.returncode, walked.stdout)
        return {"full_walk_end": end, "seconds": round(m.now() - t, 1)}

    def accepted():
        before = len(d.walk_lines()[1])
        d.release_audit()
        count, _ = d.walked(before)
        rc, text = d.resume(RAILS[0], "resume")
        verify_resume_accepted(rc, text)
        (d.work / "evidence" / "resume-accepted.txt").write_text(text)
        return {"accepted": text.strip()[-200:], "audits": count}

    def breach():
        d.pause(RAILS[0])
        d.stop()
        first = d.psql("SELECT min(first) FROM segment").stdout.strip()
        need(first.isdigit(), f"the journal holds no archived segment: {first!r}")
        generation = d.psql("SELECT encode(generation, 'hex') FROM segment ORDER BY first LIMIT 1").stdout.strip()
        key = f"r/fbx-journal/{generation}/{int(first):020d}"
        original = d.mc("cat", key).stdout
        _, rest = original.split("\n", 1)
        d.mc("pipe", key, stdin='{"corrupt":true}\n' + rest)
        fault = d.psql(f"REVOKE EXECUTE ON FUNCTION {NOTE_WALK} FROM fbx_writer")
        need(fault.returncode == 0, f"the harness could not remove the writer's right to record the walk: {fault.stderr}")
        d.start()
        d.release_audit()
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
        logs = d.dc("logs", "--no-color", "--timestamps", "exchange", check=False).stdout
        (d.work / "evidence" / "breach-start.log").write_text(logs)
        ctx["segment"], ctx["original"] = key, original
        return {"segment": key, "database_latches": latched}

    def honoured():
        key, original = ctx["segment"], ctx["original"]
        d.mc("pipe", key, stdin=original)
        granted = d.psql(f"GRANT EXECUTE ON FUNCTION {NOTE_WALK} TO fbx_writer")
        need(granted.returncode == 0, f"the harness could not give the writer its right back: {granted.stderr}")
        before = d.walk_lines()[1]
        d.start()
        d.release_audit()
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
        d.release_audit()
        count, logs = d.walked(len(before))
        (d.work / "evidence" / "removed-restart.log").write_text(logs)
        rc, text = d.resume(RAILS[0], "resume-cleared")
        verify_resume_accepted(rc, text)
        return {"clean_audits": count, "accepted": text.strip()[-200:]}

    try:
        m.restore_steps([("rails.stack", stack), ("rails.restore_marked", marked), ("rails.serve_refused_while_rails_run", refused),
                         ("rails.pause_by_tool_then_serve", paused), ("rails.early_resume_refused", early), ("rails.R12_full_walk", walk),
                         ("rails.two_key_resume_accepted", accepted), ("rails.breach_marker_written_database_write_fails", breach),
                         ("rails.marker_honoured_after_clean_audit", honoured), ("rails.removal_then_resume_accepted", removed)])
    finally:
        d.agent_stop()
        logs = d.dc("logs", "--no-color", "--timestamps", "exchange", check=False, timeout=300)
        (d.work / "evidence" / "exchange.log").write_text(logs.stdout + logs.stderr)
        d.dc("down", "-v", "--remove-orphans", check=False, timeout=600)
