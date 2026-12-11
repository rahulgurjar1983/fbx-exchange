import json
import os
import re
import socket
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.dont_write_bytecode = True
os.environ["FBX_RIG_DIR"] = tempfile.mkdtemp()
sys.path.insert(0, str(Path(__file__).resolve().parent))
import rails
import rehearsal as r

GOOD = {
    "R1": lambda: r.verify_r1("status: disabled"),
    "R2": lambda: r.verify_r2(0, {"head": "g:3:h", "checkpoint": "g:1:a", "records": 2, "segments": 1, "limit": 350000}, "g:3:h"),
    "R3": lambda: r.verify_r3([], "/rig/operator/invites"),
    "R4": lambda: r.verify_r4(0, "unsealed secrets/x.tar.age into /s: 15 files", True),
    "R5": lambda: r.verify_r5(0, "P00 INFO: restore command end: completed successfully\nrestored into g14r_postgres in 40.0 s"),
    "R6": lambda: r.verify_r6("f", 0, "90103"),
    "R7": lambda: r.verify_r7(0, "g:3:h", "g:3:h"),
    "R7b": lambda: r.verify_r7b(0, {"suspended": 6}, 0, "0"),
    "R8": lambda: r.verify_r8(0, "lost-owner aa opened at 5 after the database cut 4\nPASS 2 accounts", ["aa"]),
    "R9a": lambda: r.verify_r9a(200, {"reply": "accepted"}),
    "R9": lambda: r.verify_r9({"a": 200, "b": 204}, {"a": 200, "b": (200, 204)}),
    "R9b": lambda: r.verify_r9b(True),
    "R10": lambda: r.verify_r10(0, "backup command end: completed successfully", 0),
    "P": lambda: r.verify_p([]),
}
PLANTED = {
    "R1": lambda: r.verify_r1("status: enabled"),
    "R2": lambda: r.verify_r2(0, {"head": "g:2:x", "checkpoint": "g:1:a", "records": 1, "segments": 1, "limit": 350000}, "g:3:h"),
    "R3": lambda: r.verify_r3(["g14r_postgres"], "/rig/operator/invites"),
    "R4": lambda: r.verify_r4(0, "unsealed secrets/x.tar.age into /s: 15 files", False),
    "R5": lambda: r.verify_r5(0, ""),
    "R6": lambda: r.verify_r6("f", 1, 'database "journal" does not exist'),
    "R7": lambda: r.verify_r7(0, "g:2:x", "g:3:h"),
    "R7b": lambda: r.verify_r7b(0, {"suspended": 6}, 0, "1"),
    "R8": lambda: r.verify_r8(1, "account aa identity none kratos no\nFAIL aa has 0 owner rows", ["aa"]),
    "R9a": lambda: r.verify_r9a(503, {"code": "records_unavailable"}),
    "R9": lambda: r.verify_r9({"late revoked key (u3), after": 200}, {"late revoked key (u3), after": 401}),
    "R9b": lambda: r.verify_r9b(False),
    "R10": lambda: r.verify_r10(0, "verification failed", 0),
    "P": lambda: r.verify_p(["1 balance differences"]),
}
failures = 0
r.save({
    "disaster_at": 1000,
    "first_new": {"at": 1224.6},
    "rails_rto": {"rto_seconds": 182.2, "pause_seconds": 18.6},
})
r.STEPS.touch()
r.phase_measure()
measurement = json.loads(r.STEPS.read_text().splitlines()[-1])
if ((measurement.get("workload"), measurement["rto_seconds"]) == ("certification journal", 224.6)
        and not any(name in measurement for name in ("rto_with_the_pause_seconds", "rails_drill_rto_seconds", "rails_pause_seconds"))):
    print("PASS measure: the certification journal reports only its own interval")
else:
    failures += 1
    print(f"FAIL measure: expected only the certification journal's labeled 224.6 s interval: {measurement}")

recovery_answer = (503, {"code": "recovering", "outcome": "not_applied"})
opened_answer = (200, {})


def listener_answers(answer):
    return dict.fromkeys(("public", "custody", "operator"), answer)


def pause_records(first):
    return [json.dumps({"seq": seq, "kind": "rail_paused", "body": {
        "rail": rail, "cause": "operator", "operators": [{}],
    }}) for seq, rail in enumerate(rails.RAILS, first)]


GOOD.update({
    "rails.recovering": lambda: rails.verify_recovering(503, {"code": "recovering", "outcome": "not_applied"}),
    "rails.open": lambda: rails.verify_open(200),
    "rails.paused": lambda: rails.verify_paused_records(pause_records(31), after=30),
    "rails.listeners_closed": lambda: rails.verify_listener_probes({**listener_answers(recovery_answer), "operator": (503, "")}, recovering=True),
    "rails.listeners_open": lambda: rails.verify_listener_probes(listener_answers(opened_answer), recovering=False),
    "rails.early": lambda: rails.verify_early_refusal(1, f"the operator listener refused it (409 Conflict): {rails.EARLY}"),
    "rails.marked": lambda: rails.verify_marker_refusal(1, f"the operator listener refused it (409 Conflict): {rails.MARKED}"),
    "rails.accepted": lambda: rails.verify_resume_accepted(0, 'journaled: {"first":true,"position":{"seq":9}}\n'),
    "rails.unrecorded": lambda: rails.verify_breach_unrecorded(0, "0"),
    "rails.marker_present": lambda: rails.verify_marker(0, True),
    "rails.marker_absent": lambda: rails.verify_marker(1, False),
    "rails.writable": lambda: rails.verify_writable(0, ""),
    "rails.live": lambda: rails.verify_live_recovering(200, {"state": "recovering"}),
    "rails.custody_refused": lambda: rails.verify_custody_refused(503, {"code": "recovering", "state": "recovering", "outcome": "not_applied"}),
    "rails.backed_up": lambda: rails.verify_backed_up(0, "P00 INFO: backup command end: completed successfully"),
    "rails.ahead": lambda: rails.verify_archive_ahead_of_backup(28, 9031),
    "rails.lost": lambda: rails.verify_lost([], False),
    "rails.catch_up": lambda: rails.verify_catch_up(0, "g:9031:h", "g:9031:h", 9003),
    "R12": lambda: r.verify_full_walk(0, "end: g:9031 h\nstop: end\n9031 checked, 0 not on the chain\n"),
})
PLANTED.update({
    "rails.recovering": lambda: rails.verify_recovering(200, {"markets": []}),
    "rails.open": lambda: rails.verify_open(503),
    "rails.paused": lambda: rails.verify_paused_records(pause_records(28), after=30),
    "rails.listeners_closed": lambda: rails.verify_listener_probes({**listener_answers(recovery_answer), "operator": opened_answer}, recovering=True),
    "rails.listeners_open": lambda: rails.verify_listener_probes({**listener_answers(opened_answer), "custody": recovery_answer}, recovering=False),
    "rails.early": lambda: rails.verify_early_refusal(0, 'journaled: {"first":true}'),
    "rails.marked": lambda: rails.verify_marker_refusal(1, f"the operator listener refused it (409 Conflict): {rails.EARLY}"),
    "rails.accepted": lambda: rails.verify_resume_accepted(1, f"the operator listener refused it (409 Conflict): {rails.EARLY}"),
    "rails.unrecorded": lambda: rails.verify_breach_unrecorded(0, "1"),
    "rails.marker_present": lambda: rails.verify_marker(1, True),
    "rails.marker_absent": lambda: rails.verify_marker(0, False),
    "rails.writable": lambda: rails.verify_writable(1, "touch: cannot touch '/var/lib/fbx/probe': Permission denied"),
    "rails.live": lambda: rails.verify_live_recovering(503, {"code": "recovering", "state": "recovering"}),
    "rails.custody_refused": lambda: rails.verify_custody_refused(409, {"code": "lease"}),
    "rails.backed_up": lambda: rails.verify_backed_up(0, "ERROR: [082]: WAL segment was not archived before the 120000ms timeout"),
    "rails.ahead": lambda: rails.verify_archive_ahead_of_backup(28, 28),
    "rails.lost": lambda: rails.verify_lost(["g14m_postgres"], False),
    "rails.catch_up": lambda: rails.verify_catch_up(0, "g:9031:h", "g:9031:h", 0),
    "R12": lambda: r.verify_full_walk(1, "stop: segment g/1 is not its defined segment\n"),
})
for step in GOOD:
    try:
        GOOD[step]()
    except (r.StopLine, rails.Refused) as e:
        failures += 1
        print(f"FAIL {step}: a good observation stopped: {e}")
    try:
        PLANTED[step]()
        failures += 1
        print(f"FAIL {step}: a planted failure did not stop")
    except (r.StopLine, rails.Refused):
        print(f"PASS {step}: a planted failure stops")
ran = []
order = ["R1", "R3", "R4", "R5", "R6", "R7", "R2", "R7b", "R8", "R9", "R9a", "R9b", "P", "R10"]


def stepper(name, planted):
    def step():
        ran.append(name)
        if name == planted:
            PLANTED[name]()
    return step


r.STEPS.parent.mkdir(parents=True, exist_ok=True)
for planted in order:
    ran.clear()
    try:
        r.restore_steps([(n, stepper(n, planted)) for n in order])
        failures += 1
        print(f"FAIL driver: a planted {planted} did not end the restore")
    except SystemExit as e:
        after = ran[ran.index(planted) + 1:]
        if after or "STOP at " + planted not in str(e):
            failures += 1
            print(f"FAIL driver: after a planted {planted} these still ran: {after}")
        elif order.index(planted) < order.index("R9a") and "R9a" in ran:
            failures += 1
            print(f"FAIL driver: a failed {planted} reached serving")
        else:
            print(f"PASS driver: a planted {planted} stops the restore; nothing after it runs, serving included")


class Standby(BaseHTTPRequestHandler):
    def reply(self, code):
        self.send_response(503)
        self.end_headers()
        self.wfile.write(json.dumps({"code": code}).encode())

    def do_GET(self):
        self.reply("markets")

    def do_POST(self):
        self.reply("standby" if self.path == "/v1/orders" and self.headers["fbx-generation"] == generation else "wrong-probe")


generation = "01" * 16
key = r.STEPS.parent / "test-key.json"
key.write_text(json.dumps({"account": "02" * 16, "id": "03" * 16, "scope": "trade", "secret": "04" * 32}))
key.chmod(0o600)
extra_orders = r.growth_order_ids({"orders": [{"id": 5}, {"id": 7}, {"id": 9}]}, [{"order": 5}, {"order": 9}])
if extra_orders != [7]:
    failures += 1
    print(f"FAIL growth cleanup: expected to cancel only order 7, got {extra_orders}")
else:
    print("PASS growth cleanup: seeded resting orders survive")
with ThreadingHTTPServer(("127.0.0.1", 0), Standby) as server:
    worker = threading.Thread(target=server.serve_forever)
    worker.start()
    try:
        refused = r.fbx_request.signed(f"http://127.0.0.1:{server.server_port}", key, "POST", "/v1/orders", b"{}", generation=generation)
        if refused != (503, {"code": "standby"}):
            failures += 1
            print(f"FAIL old-host probe: expected the order refusal, got {refused}")
        else:
            print("PASS old-host probe: the order is sent even when markets cannot serve")
    finally:
        server.shutdown()
        worker.join()
class StartingAuth(BaseHTTPRequestHandler):
    requests = 0

    def do_GET(self):
        type(self).requests += 1
        if self.path == "/sessions/whoami" and self.headers.get("Cookie") == "session=test":
            if self.requests == 1:
                self.connection.shutdown(socket.SHUT_RDWR)
                return
            self.send_response(401 if self.requests == 2 else 200)
        else:
            self.send_response(400)
        self.end_headers()


with ThreadingHTTPServer(("127.0.0.1", 0), StartingAuth) as server:
    worker = threading.Thread(target=server.serve_forever)
    worker.start()
    try:
        auth = f"http://127.0.0.1:{server.server_port}"
        assert r.old_session_status(auth, {"session": "test"}) == 401
        assert StartingAuth.requests == 2
        assert r.old_session_status(auth, {"session": "test"}) == 200
        assert StartingAuth.requests == 3
        print("PASS R9 retries a transport failure and keeps the first HTTP verdict")
    finally:
        server.shutdown()
        worker.join()

class Readiness(BaseHTTPRequestHandler):
    paths = []

    def do_GET(self):
        self.paths.append(self.path)
        if self.path == "/v1/markets":
            first = self.paths.count(self.path) == 1
            status, body = (503, {"code": "resuming"}) if first else (200, {"generation": generation})
        else:
            status, body = 401, {}
        self.send_response(status)
        self.end_headers()
        self.wfile.write(json.dumps(body).encode())


with ThreadingHTTPServer(("127.0.0.1", 0), Readiness) as server:
    worker = threading.Thread(target=server.serve_forever)
    worker.start()
    try:
        base = f"http://127.0.0.1:{server.server_port}"
        r.wait_for_recovery_ready(base, generation, time.monotonic() + 3)
        assert Readiness.paths == ["/v1/markets", "/v1/markets", "/auth/sessions/whoami"]
        try:
            r.wait_for_recovery_ready(base, "02" * 16, time.monotonic() + 3)
        except r.StopLine:
            assert Readiness.paths[-1] == "/v1/markets"
        else:
            raise AssertionError("R9 accepted a different generation")
        print("PASS R9 waits for HTTP during startup and refuses another generation")
    finally:
        server.shutdown()
        worker.join()

import subprocess

for n, secret in enumerate(rails.VECTOR_OPERATORS):
    private, public = rails.openssh_key(secret, f"fbx-rig-operator-{n}")
    keyfile = r.STEPS.parent / f"op{n}"
    keyfile.write_text(private)
    keyfile.chmod(0o600)
    derived = subprocess.run(["ssh-keygen", "-y", "-f", str(keyfile)], capture_output=True, text=True, check=True).stdout
    if derived.split()[:2] != public.split()[:2]:
        failures += 1
        print(f"FAIL rails: the OpenSSH key made from vector operator {n} is not the key ssh-keygen reads from it")
    else:
        print(f"PASS rails: vector operator {n} makes an OpenSSH key ssh-keygen accepts")
journal = rails.journal_sql(rails.journal_lines())
if journal.count("$fbx$") != 2 * rails.LINES or "fbx_acquire" not in journal:
    failures += 1
    print("FAIL rails: the journal load does not append exactly the vector lines")
else:
    print("PASS rails: the journal load appends the vector's first lines under one lease")
order = [name for name, _ in rails.ORDER]
planted_for = {name: PLANTED[key] for name, key in rails.ORDER if key in PLANTED}
new_plants = {
    "rails.feedback_retained": lambda: rails.verify_feedback_count(0, "0", 1),
    "rails.feedback_expired": lambda: rails.verify_feedback_count(0, "1", 0),
    "rails.first_order_accepted": lambda: rails.verify_recovered_order(409, {}, "g", 100),
    "rails.first_custody_accepted": lambda: rails.verify_recovered_authorize(409, {}, "g", 100, 1),
    "rails.recovery_times": lambda: rails.recovery_times(2000, None, 2211.375),
    "rails.wal_archiving": lambda: rails.verify_archiving(268, "00000001000000010000000C", "00000001000000010000000D", "00000001000000000000000B"),
}
planted_for.update(new_plants)
for name in ("rails.R4_recovery_marked", "rails.authorize_refused_while_running", "rails.listeners_refused_with_prebackup_pauses", "rails.listeners_served_after_fresh_pauses", "rails.R4_restore_database",
             "rails.R6_catch_up", "rails.R1_fence"):
    if name not in order:
        failures += 1
        print(f"FAIL rails: the drill has no step {name}")
if order.index("rails.R4_recovery_marked") != order.index("rails.R4_restore_database") + 1 or order.index("rails.R4_recovery_marked") > order.index("rails.R6_catch_up"):
    failures += 1
    print("FAIL rails: the marker is not checked right after R4, before R6 writes it again")
required_order = [
    "rails.authorize_refused_while_running", "rails.pause_before_backup", "rails.backup",
    "rails.R4_restore_database", "rails.R6_catch_up", "rails.R7_verify", "rails.R8_suspend_keys",
    "rails.listeners_refused_with_prebackup_pauses", "rails.pause_by_tool_then_serve",
    "rails.listeners_served_after_fresh_pauses",
]
if [name for name in order if name in required_order] != required_order:
    failures += 1
    print("FAIL rails: the write, pre-backup pauses, restore checks and listener probes are out of order")
def recovery_proof_step(name, work):
    try:
        work()
    except (AttributeError, rails.Refused) as error:
        return f"{name}: {error}"
    return None


def rails_transaction_plants():
    gen = "ab" * 16
    account = "00" * 14 + "a001"
    order = {"reply": "accepted", "order": 101, "watermark": {"gen": gen, "seq": 102}}
    custody = {"first": True, "position": {"generation": gen, "seq": 103}, "fence": 1}
    archived_order = {"kind": "order_accepted", "account": account, "seq": 101, "gen": gen,
                      "body": {"client_id": 328}}
    archived_custody = {"kind": "attempt_authorized", "account": account, "seq": 103, "gen": gen,
                        "body": {"id": 27, "attempt": 1}}
    failed = 0
    for label, verify, good, plants in [
        ("order", "verify_recovered_order", (200, order, gen, 100),
         [(0, None, gen, 100), (409, {"reply": "rejected"}, gen, 100), (200, {"reply": "accepted"}, gen, 100)]),
        ("custody", "verify_recovered_authorize", (200, custody, gen, 100, 1),
         [(0, None, gen, 100, 1), (409, {"code": "refused"}, gen, 100, 1),
          (200, {**custody, "first": False}, gen, 100, 1)]),
        ("archived order", "verify_recovered_record", (archived_order, gen, 101, "order_accepted", account, {"client_id": 328}),
         [(None, gen, 101, "order_accepted", account, {"client_id": 328}),
          (archived_order, gen, 101, "order_accepted", account, {"client_id": 999})]),
        ("archived custody", "verify_recovered_record", (archived_custody, gen, 103, "attempt_authorized", account, {"id": 27}),
         [(None, gen, 103, "attempt_authorized", account, {"id": 27}),
          (archived_custody, gen, 103, "attempt_authorized", account, {"id": 99})]),
        ("feedback during recovery", "verify_feedback_count", (0, "1", 1), [(0, "0", 1)]),
        ("feedback after recovery", "verify_feedback_count", (0, "0", 0), [(0, "1", 0)]),
    ]:
        check = getattr(rails, verify, None)
        if check is None or recovery_proof_step(label, lambda: check(*good)):
            print(f"FAIL rails: the {label} success observation is missing or refused")
            failed += 1
            continue
        for plant in plants:
            if not recovery_proof_step(label, lambda: check(*plant)):
                print(f"FAIL rails: a planted {label} observation passed")
                failed += 1
        print(f"Checked rails {label} observations")
    measure = getattr(rails, "recovery_times", None)
    expected = {"disaster_at": 2000, "order_accepted_at": 2210.125, "custody_accepted_at": 2211.375,
                "order_rto_seconds": 210.125, "custody_rto_seconds": 211.375}
    if measure is None or measure(2000, 2210.125, 2211.375) != expected:
        print("FAIL rails: the two RTOs did not use the rails disaster and acceptance timestamps")
        failed += 1
    return failed


def answers(*replies):
    sent = []

    def send():
        sent.append(len(sent))
        return replies[min(len(sent), len(replies)) - 1]
    return send, sent


RESUMING = (503, {"code": "resuming", "outcome": "not_applied", "message": "journaling the scheduled times missed while down"})


def resuming_cases():
    gen = "ab" * 16
    accepted = (200, {"reply": "accepted", "order": 101, "watermark": {"gen": gen, "seq": 102}})
    serving = (200, {"state": "serving", "generation": gen})
    failed = 0

    def case(label, work, passes):
        nonlocal failed
        try:
            outcome = work()
        except (AssertionError, AttributeError, TypeError, rails.Refused) as error:
            outcome = error
        ok = not isinstance(outcome, Exception) if passes else isinstance(outcome, rails.Refused)
        if not ok:
            failed += 1
        print(f"{'PASS' if ok else 'FAIL'} rails resuming: {label} ({outcome})")
        return outcome

    def first_order(replies, seconds):
        send, sent = answers(*replies)
        seq, status, answer, waited = rails.recovered_order(r, send, gen, 100, seconds)
        if len(sent) != len(replies) or seq != 101 or waited <= 0:
            raise AssertionError(f"sent {len(sent)} orders, seq {seq}, waited {waited}")
        return {"sent": len(sent), "waited": waited}

    def first_order_refused(replies, seconds):
        send, sent = answers(*replies)
        try:
            rails.recovered_order(r, send, gen, 100, seconds)
        finally:
            if len(sent) != 1:
                raise AssertionError(f"a refusal other than resuming was retried: {len(sent)} orders")

    def primary(replies, seconds):
        probe, sent = answers(*replies)
        waited = rails.primary_caught_up(r, probe, seconds)
        if len(sent) != len(replies) or waited <= 0:
            raise AssertionError(f"probed {len(sent)} times, waited {waited}")
        return {"probes": len(sent), "waited": waited}

    case("the first order after one resuming answer is sent again and accepted, with the wait counted",
         lambda: first_order([RESUMING, accepted], r.RESUMING_SECONDS), True)
    case("a first order that stays resuming past the bound fails",
         lambda: first_order_refused([RESUMING], 0), False)
    case("a first order refused for another reason fails at once",
         lambda: first_order_refused([(409, {"reply": "rejected", "code": "refused"})], r.RESUMING_SECONDS), False)
    case("a first order answered recovering fails at once",
         lambda: first_order_refused([(503, {"code": "recovering", "outcome": "not_applied"})], r.RESUMING_SECONDS), False)
    case("the primary's status after one resuming answer is probed again and its catch-up wait counted",
         lambda: primary([RESUMING, serving], r.LONG_WAIT_SECONDS), True)
    case("a primary that stays resuming past the bound fails",
         lambda: primary([RESUMING], 0), False)
    case("a primary status other than serving fails",
         lambda: primary([(503, {"code": "recovering", "outcome": "not_applied"})], r.LONG_WAIT_SECONDS), False)
    return failed


def archiving_cases():
    failed = 0
    switched = "000000010000000000000005"
    cases = [
        ("archiving that never failed and holds the switched segment passes", (0, "", switched, switched), True),
        ("a failure older than the last archived segment passes", (2, "000000010000000000000002", switched, switched), True),
        ("archiving that is failing now fails", (268, "00000001000000010000000C", switched, "00000001000000000000000B"), False),
        ("a failure at the switched segment fails", (1, switched, switched, "000000010000000000000004"), False),
        ("a switched segment not yet archived fails", (0, "", switched, "000000010000000000000004"), False),
        ("nothing archived at all fails", (0, "", switched, ""), False),
    ]
    for label, row, passes in cases:
        try:
            rails.verify_archiving(*row)
            outcome = None
        except (AttributeError, TypeError, rails.Refused) as error:
            outcome = error
        ok = outcome is None if passes else isinstance(outcome, rails.Refused)
        if not ok:
            failed += 1
        print(f"{'PASS' if ok else 'FAIL'} rails archiving: {label} ({outcome})")
    steps = [name for name, _ in rails.ORDER]
    placed = ("rails.wal_archiving" in steps
              and steps.index("rails.stack") < steps.index("rails.wal_archiving") < steps.index("rails.pause_before_backup"))
    if not placed:
        failed += 1
    print(f"{'PASS' if placed else 'FAIL'} rails archiving: WAL archiving is proved after the stack starts and before the pauses open the catch-up")
    return failed


def retimed_journal_cases():
    import contextlib
    import datetime
    import hashlib
    import io
    import subprocess
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    import journal_lines as jl
    failed = 0

    def say(ok, label, detail=""):
        nonlocal failed
        if not ok:
            failed += 1
        print(f"{'PASS' if ok else 'FAIL'} rails journal: {label}{f' ({detail})' if detail else ''}")

    def oracle(doc):
        path = r.STEPS.parent / "oracle-mainnet.json"
        path.write_text(json.dumps(doc))
        with contextlib.redirect_stdout(io.StringIO()):
            return jl.check_mainnet(path)

    committed = jl.LINES_MAINNET.read_bytes()
    try:
        import retime_vector as rv
    except ImportError as error:
        say(False, "check/recovery/retime_vector.py makes the drill's journal", error)
        return failed
    doc = json.loads(committed)
    utc = datetime.timezone.utc
    for start in (datetime.datetime(2026, 12, 11, 12, 0, 0, 500000, tzinfo=utc), datetime.datetime(2026, 12, 12, 0, 2, 30, tzinfo=utc)):
        launch = rv.launch_for(doc, rails.LINES, start)
        made = rv.retime(doc, launch)
        lines = [json.loads(item["line"]) for item in made["journals"][0]["lines"]]
        times = [rv.instant(record["time"]) for record in lines]
        loaded = times[rails.LINES - 1]
        span = rv.instant(json.loads(doc["journals"][0]["lines"][rails.LINES - 1]["line"])["time"]) - rv.instant(json.loads(doc["journals"][0]["lines"][0]["line"])["time"])
        say(times[0] == launch and loaded <= start and start - loaded < datetime.timedelta(days=1),
            f"for a run starting {start.isoformat()} the journal launches at {launch.isoformat()}, its last loaded record before the start",
            f"backlog {start - times[0]}, the vector's own span {span}")
        fails = oracle(made)
        say(fails == 0, f"the repo's journal oracle accepts the copy made for {start.isoformat()}: chain, operator signatures and 24-hour owner wallets", f"{fails} failed")
        say(json.dumps(rv.retime(doc, launch), sort_keys=True) == json.dumps(made, sort_keys=True), "the copy is the same for the same launch")
    unsigned = json.loads(json.dumps(made))
    items = unsigned["journals"][0]["lines"]
    for index, item in enumerate(items):
        record = json.loads(item["line"])
        if record["kind"] == "owner_wallet_added":
            record["body"]["active_at"] = rv.stamp(rv.instant(record["body"]["active_at"]) + datetime.timedelta(seconds=1))
            items[index] = {"line": rv.canonical(record), "hash": hashlib.sha256(rv.canonical(record).encode()).hexdigest()}
            for later in range(index + 1, len(items)):
                after = json.loads(items[later]["line"])
                if after["kind"] not in ("launch", "format_upgrade", "region_loss_recovery") and after["seq"] > 1:
                    after["prev"] = items[later - 1]["hash"]
                items[later] = {"line": rv.canonical(after), "hash": hashlib.sha256(rv.canonical(after).encode()).hexdigest()}
            break
    say(oracle(unsigned) > 0, "a copy whose signed body changed without new signatures is refused by the oracle")
    say(jl.LINES_MAINNET.read_bytes() == committed, "the committed mainnet vector is unchanged", hashlib.sha256(committed).hexdigest())
    sql = rails.journal_sql([item["line"] for item in made["journals"][0]["lines"]])
    say(sql.count("$fbx$") == 2 * rails.LINES and made["journals"][0]["lines"][0]["line"] in sql
        and doc["journals"][0]["lines"][0]["line"] not in sql, "the journal load appends the run's copy, not the committed vector")
    out = r.STEPS.parent / "rails-journal.json"
    cli = subprocess.run([sys.executable, "-I", str(Path(rv.__file__)), "--start", "2026-12-11T12:00:00.500000Z",
                          "--loaded", str(rails.LINES), "--out", str(out)], capture_output=True, text=True)
    digest = hashlib.sha256(out.read_bytes()).hexdigest() if out.exists() else None
    say(cli.returncode == 0 and digest is not None and f"sha256 {digest}" in cli.stdout and "launch 2026-12-10T" in cli.stdout,
        "the command writes the copy and prints its launch and sha256", (cli.stdout + cli.stderr).strip()[-300:])
    return failed


failures += rails_transaction_plants()
failures += resuming_cases()
failures += archiving_cases()
failures += retimed_journal_cases()
new_steps =["rails.feedback_retained", "rails.feedback_expired", "rails.two_key_resume_accepted",
             "rails.first_order_accepted", "rails.first_custody_accepted", "rails.recovery_times"]
if [name for name in order if name in new_steps] != new_steps:
    print("FAIL rails: retention, expiry, resume, accepted transactions and measurement are out of order")
    failures += 1
for name in order:
    ran = []

    def stepper(step):
        def run_step():
            ran.append(step)
            if step == name:
                planted_for[step]()
        return run_step

    try:
        r.restore_steps([(n, stepper(n)) for n in order])
        failures += 1
        print(f"FAIL rails driver: a planted {name} did not end the drill")
    except SystemExit as e:
        after = ran[ran.index(name) + 1:]
        if after or "STOP at " + name not in str(e):
            failures += 1
            print(f"FAIL rails driver: after a planted {name} these still ran: {after}")
        else:
            print(f"PASS rails driver: a planted {name} stops the drill and nothing after it runs")

refusal_lines = {
    "A": "fbx-exchange: the writer: storage: service error: unhandled error (InvalidAccessKeyId): Your account is disabled",
    "B": "fbx-exchange: the writer: does not continue the journal: the bucket holds segment g/00000000000000159461 after g/00000000000000159434, this database's last defined segment: the database is behind the archive",
    "C": "fbx-exchange: the writer: does not continue the journal: this journal has archived nothing, but the bucket holds segments",
}
other_form = "fbx-exchange: the writer: integrity breach: the object at g/00000000000000158415 is not its defined segment"
benign = "exchange-1  | listening FBX_LISTEN 127.0.0.1:8080"
for mode, line in refusal_lines.items():
    if not re.search(r.FENCE_REFUSALS[mode], line) or re.search(r.FENCE_REFUSALS[mode], benign):
        failures += 1
        print(f"FAIL fence: mode {mode}'s refusal pattern does not match its refusal line or matches a line that refuses nothing")
    else:
        print(f"PASS fence: mode {mode}'s refusal pattern matches its refusal and not a listening line")
if not re.search(r.FENCE_REFUSALS["B"], other_form) or re.search(r.FENCE_REFUSALS["A"], other_form) or re.search(r.FENCE_REFUSALS["C"], other_form):
    failures += 1
    print("FAIL fence: mode B does not take the old database's own segment-mismatch refusal, or another mode takes it")
else:
    print("PASS fence: mode B takes the old database's segment-mismatch refusal as well as the behind-the-archive one")

if failures:
    sys.exit(f"{failures} failed")
